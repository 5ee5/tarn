//! The language server: what an editor sends and what it gets back.
//!
//! Most tests talk to the server in the test's own process, message by
//! message. One runs `tarn lsp` as an editor would, over its standard input
//! and output.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use tarn::lsp::Server;
use tarn::lsp::json::{Json, num, obj, text};

/// An editor: a server, a directory of its own, and the documents it has
/// open.
struct Editor {
    server: Server,
    dir: PathBuf,
    next_id: usize,
    docs: std::collections::BTreeMap<String, String>,
}

static DIRS: AtomicUsize = AtomicUsize::new(0);

impl Editor {
    fn new() -> Editor {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "lsp-{}-{}",
            std::process::id(),
            DIRS.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let mut editor = Editor {
            server: Server::new(),
            dir,
            next_id: 0,
            docs: Default::default(),
        };
        let root = editor.uri("");
        let answer = editor.request(
            "initialize",
            obj([("processId", Json::Null), ("rootUri", text(root))]),
        );
        assert!(
            answer
                .get("capabilities")
                .get("hoverProvider")
                .eq(&Json::Bool(true))
        );
        editor.notify("initialized", obj([]));
        editor
    }

    fn uri(&self, name: &str) -> String {
        format!("file://{}/{name}", self.dir.display())
    }

    /// Writes a file that the editor does not have open.
    fn on_disk(&self, name: &str, content: &str) {
        let path = self.dir.join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, content).expect("a file");
    }

    fn send(&mut self, message: Json) -> Vec<Json> {
        let answers = self.server.handle(&message);
        for answer in &answers {
            assert!(
                answer.get("error").get("code") != &Json::Num(-32603.0),
                "the server failed on {message}"
            );
        }
        answers
    }

    /// Sends a request and returns its result; fails on an error response.
    fn request(&mut self, method: &str, params: Json) -> Json {
        self.next_id += 1;
        let id = num(self.next_id);
        let answers = self.send(obj([
            ("jsonrpc", text("2.0")),
            ("id", id.clone()),
            ("method", text(method)),
            ("params", params),
        ]));
        assert_eq!(answers.len(), 1, "one response to `{method}`");
        assert_eq!(answers[0].get("id"), &id);
        assert!(
            answers[0].get("error").is_null(),
            "`{method}` failed: {}",
            answers[0]
        );
        answers[0].get("result").clone()
    }

    /// Sends a notification and returns the diagnostics that came back: for
    /// each file, by name relative to the editor's directory, its list.
    fn notify(&mut self, method: &str, params: Json) -> Vec<(String, Vec<Json>)> {
        let answers = self.send(obj([
            ("jsonrpc", text("2.0")),
            ("method", text(method)),
            ("params", params),
        ]));
        let prefix = self.uri("");
        answers
            .iter()
            .map(|a| {
                assert_eq!(
                    a.get("method").as_str(),
                    Some("textDocument/publishDiagnostics")
                );
                let uri = a.get("params").get("uri").as_str().expect("a uri");
                (
                    uri.strip_prefix(&prefix).unwrap_or(uri).to_string(),
                    a.get("params").get("diagnostics").as_arr().to_vec(),
                )
            })
            .collect()
    }

    fn open(&mut self, name: &str, content: &str) -> Vec<(String, Vec<Json>)> {
        self.docs.insert(name.to_string(), content.to_string());
        let uri = self.uri(name);
        self.notify(
            "textDocument/didOpen",
            obj([(
                "textDocument",
                obj([
                    ("uri", text(uri)),
                    ("languageId", text("tarn")),
                    ("version", num(1)),
                    ("text", text(content)),
                ]),
            )]),
        )
    }

    fn change(&mut self, name: &str, content: &str) -> Vec<(String, Vec<Json>)> {
        self.docs.insert(name.to_string(), content.to_string());
        let uri = self.uri(name);
        self.notify(
            "textDocument/didChange",
            obj([
                (
                    "textDocument",
                    obj([("uri", text(uri)), ("version", num(2))]),
                ),
                (
                    "contentChanges",
                    Json::Arr(vec![obj([("text", text(content))])]),
                ),
            ]),
        )
    }

    fn close(&mut self, name: &str) -> Vec<(String, Vec<Json>)> {
        self.docs.remove(name);
        let uri = self.uri(name);
        self.notify(
            "textDocument/didClose",
            obj([("textDocument", obj([("uri", text(uri))]))]),
        )
    }

    /// The position of the `nth` occurrence (from 0) of `needle` in an open
    /// document, `inside` characters into it.
    fn at(&self, name: &str, needle: &str, nth: usize, inside: usize) -> Json {
        let content = &self.docs[name];
        let start = content
            .match_indices(needle)
            .nth(nth)
            .unwrap_or_else(|| panic!("`{needle}` number {nth} is not in {name}"))
            .0;
        let before = &content[..start];
        let line = before.matches('\n').count();
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let units: usize = content[line_start..start]
            .chars()
            .map(char::len_utf16)
            .sum();
        obj([
            ("textDocument", obj([("uri", text(self.uri(name)))])),
            (
                "position",
                obj([("line", num(line)), ("character", num(units + inside))]),
            ),
        ])
    }

    /// What hovering over `needle` shows, as markdown; empty if nothing.
    fn hover(&mut self, name: &str, needle: &str, nth: usize) -> String {
        let params = self.at(name, needle, nth, 1);
        let result = self.request("textDocument/hover", params);
        result
            .get("contents")
            .get("value")
            .as_str()
            .unwrap_or("")
            .to_string()
    }

    /// Where `needle` is defined: the file, by name relative to the
    /// editor's directory, and the text of the range in that file.
    fn definition(&mut self, name: &str, needle: &str, nth: usize) -> Option<(String, String)> {
        let params = self.at(name, needle, nth, 1);
        let result = self.request("textDocument/definition", params);
        let uri = result.get("uri").as_str()?;
        let prefix = self.uri("");
        let file = uri.strip_prefix(&prefix).unwrap_or(uri).to_string();
        let content = match self.docs.get(&file) {
            Some(open) => open.clone(),
            None => {
                let path = uri.strip_prefix("file://").expect("a file");
                std::fs::read_to_string(path).expect("the file of a definition exists")
            }
        };
        Some((file, slice(&content, result.get("range"))))
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The text of a range. Every test document here is ASCII where it matters,
/// so UTF-16 units are characters.
fn slice(content: &str, range: &Json) -> String {
    let lines: Vec<&str> = content.split('\n').collect();
    let point = |p: &Json| {
        (
            p.get("line").as_usize().expect("a line"),
            p.get("character").as_usize().expect("a character"),
        )
    };
    let (l1, c1) = point(range.get("start"));
    let (l2, c2) = point(range.get("end"));
    if l1 == l2 {
        return lines[l1].chars().skip(c1).take(c2 - c1).collect();
    }
    let mut out: String = lines[l1].chars().skip(c1).collect();
    for line in &lines[l1 + 1..l2] {
        out.push('\n');
        out.push_str(line);
    }
    out.push('\n');
    out.extend(lines[l2].chars().take(c2));
    out
}

fn messages(list: &[Json]) -> Vec<String> {
    list.iter()
        .map(|d| d.get("message").as_str().unwrap_or("").to_string())
        .collect()
}

const SHAPES: &str = r#"// Shapes and their sizes.

use std.json
use geometry.{Point, scale}
use geometry

// The largest number of shapes in a drawing.
let limit = 100

enum Shape {
  // Round.
  Circle(Float)
  Rect(Float, Float)
  Dot
}

// A named thing.
struct Named {
  name: Str
  var count: Int
}

// The area of a shape,
// in square units.
fn area(shape: Shape) -> Float {
  match shape {
    Circle(r) => 3.14 * r * r
    Rect(w, h) => w * h
    Dot => 0.0
  }
}

fn Named.bump(self) -> Int {
  self.count += 1
  self.count
}

fn main(w: World) {
  let shapes = [Shape.Circle(1.0), Rect(2.0, 3.0), Dot]
  var total = 0.0
  for shape in shapes {
    total += area(shape)
  }
  let named = Named(name: "all", count: 0)
  let bumped = named.bump()
  let origin: Point = geometry.origin()
  let far = scale(origin, limit)
  let doc = json.parse("[1]")
  w.out.print("{total} {bumped} {far.x} {doc.is_ok()} {named.name.len()}")
}
"#;

const GEOMETRY: &str = r#"// Points on a grid.

pub struct Point {
  pub x: Int
  pub y: Int
}

// The point everything is measured from.
pub fn origin() -> Point => Point(x: 0, y: 0)

// Moves a point away from the origin.
pub fn scale(p: Point, by: Int) -> Point => Point(x: p.x * by, y: p.y * by)
"#;

fn shapes() -> Editor {
    let mut editor = Editor::new();
    editor.on_disk("geometry.tarn", GEOMETRY);
    let published = editor.open("shapes.tarn", SHAPES);
    assert_eq!(
        published,
        vec![("shapes.tarn".to_string(), Vec::new())],
        "the example has no errors"
    );
    editor
}

#[test]
fn the_server_says_what_it_can_do() {
    let mut server = Server::new();
    let early = server.handle(&obj([
        ("jsonrpc", text("2.0")),
        ("id", num(1)),
        ("method", text("textDocument/hover")),
        ("params", obj([])),
    ]));
    assert_eq!(early[0].get("error").get("code"), &Json::Num(-32002.0));

    let answer = server.handle(&obj([
        ("jsonrpc", text("2.0")),
        ("id", num(2)),
        ("method", text("initialize")),
        ("params", obj([("capabilities", obj([]))])),
    ]));
    let capabilities = answer[0].get("result").get("capabilities");
    assert_eq!(capabilities.get("textDocumentSync").get("change"), &num(1));
    for provider in [
        "hoverProvider",
        "definitionProvider",
        "documentFormattingProvider",
        "documentSymbolProvider",
    ] {
        assert_eq!(capabilities.get(provider), &Json::Bool(true), "{provider}");
    }
    assert_eq!(
        answer[0]
            .get("result")
            .get("serverInfo")
            .get("name")
            .as_str(),
        Some("tarn")
    );

    let unknown = server.handle(&obj([
        ("jsonrpc", text("2.0")),
        ("id", text("x")),
        ("method", text("textDocument/somethingElse")),
    ]));
    assert_eq!(unknown[0].get("error").get("code"), &Json::Num(-32601.0));
    assert_eq!(unknown[0].get("id"), &text("x"));
    // An unknown notification is passed over in silence.
    assert!(
        server
            .handle(&obj([
                ("jsonrpc", text("2.0")),
                ("method", text("$/whatever"))
            ]))
            .is_empty()
    );

    let bye = server.handle(&obj([
        ("jsonrpc", text("2.0")),
        ("id", num(3)),
        ("method", text("shutdown")),
    ]));
    assert!(bye[0].get("result").is_null() && bye[0].get("error").is_null());
    assert_eq!(server.exit, None);
    server.handle(&obj([("jsonrpc", text("2.0")), ("method", text("exit"))]));
    assert_eq!(server.exit, Some(0));

    // Leaving without `shutdown` is a failure.
    let mut rude = Server::new();
    rude.handle(&obj([("jsonrpc", text("2.0")), ("method", text("exit"))]));
    assert_eq!(rude.exit, Some(1));
}

#[test]
fn errors_arrive_as_the_text_changes() {
    let mut editor = Editor::new();
    let broken = "fn main(w: World) {\n  let n: Int = \"é😀\" + missing\n  w.out.print(n)\n}\n\nfn twice(x: Int) -> Int {\n  x * 2 +\n}\n";
    let published = editor.open("main.tarn", broken);
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].0, "main.tarn");
    let list = &published[0].1;
    let all = messages(list);
    // One mistake does not hide the others: a missing name, a wrong
    // argument and a syntax error in another function.
    assert!(
        all.iter().any(|m| m.starts_with("cannot find `missing`")),
        "{all:?}"
    );
    assert!(all.iter().any(|m| m.contains("expected")), "{all:?}");
    assert!(list.len() >= 3, "{all:?}");
    for d in list {
        assert_eq!(d.get("severity"), &num(1));
        assert_eq!(d.get("source").as_str(), Some("tarn"));
    }
    // The range counts UTF-16 units: `é` is one, `😀` is two.
    let missing = list
        .iter()
        .find(|d| {
            d.get("message")
                .as_str()
                .is_some_and(|m| m.starts_with("cannot find `missing`"))
        })
        .expect("the missing name");
    assert_eq!(
        missing.get("range"),
        &obj([
            ("start", obj([("line", num(1)), ("character", num(23))])),
            ("end", obj([("line", num(1)), ("character", num(30))])),
        ])
    );

    // The same text again changes nothing, so nothing is sent.
    assert!(editor.change("main.tarn", broken).is_empty());

    let fixed = "fn main(w: World) {\n  let n: Int = 1 + twice(2)\n  w.out.print(str(n))\n}\n\nfn twice(x: Int) -> Int {\n  x * 2\n}\n";
    assert_eq!(
        editor.change("main.tarn", fixed),
        vec![("main.tarn".to_string(), Vec::new())]
    );
}

#[test]
fn a_message_carries_its_label_its_help_and_its_notes() {
    let mut editor = Editor::new();
    let source = "fn area(w: Int, h: Int) -> Int => w * h\n\nfn area(side: Int) -> Int => side * side\n\nfn main(w: World) {\n  let total = 1\n  total = 2\n}\n";
    let published = editor.open("main.tarn", source);
    let list = &published[0].1;
    let twice = list
        .iter()
        .find(|d| {
            d.get("message")
                .as_str()
                .is_some_and(|m| m.contains("defined twice"))
        })
        .unwrap_or_else(|| panic!("no duplicate reported: {:?}", messages(list)));
    // The note that points at the first definition is related information.
    let related = twice.get("relatedInformation").as_arr();
    assert_eq!(related.len(), 1, "{twice}");
    assert_eq!(
        related[0].get("location").get("uri").as_str(),
        Some(editor.uri("main.tarn").as_str())
    );
    assert_eq!(
        slice(source, related[0].get("location").get("range")),
        "area"
    );
    let assign = list
        .iter()
        .find(|d| {
            d.get("message")
                .as_str()
                .is_some_and(|m| m.contains("cannot assign"))
        })
        .unwrap_or_else(|| panic!("no assignment error: {:?}", messages(list)));
    let message = assign.get("message").as_str().unwrap_or("");
    assert!(message.contains("\nhelp: "), "{message}");
    assert!(message.lines().count() >= 3, "{message}");
}

#[test]
fn hovering_shows_what_a_name_is() {
    let mut editor = shapes();
    let f = "shapes.tarn";
    // Locals, with the types the checker worked out.
    assert_eq!(
        editor.hover(f, "shapes =", 0),
        "```tarn\nlet shapes: List[Shape]\n```"
    );
    assert_eq!(
        editor.hover(f, "total +=", 0),
        "```tarn\nvar total: Float\n```"
    );
    assert_eq!(
        editor.hover(f, "shape)", 0),
        "```tarn\nlet shape: Shape\n```"
    );
    assert_eq!(editor.hover(f, "r * r", 0), "```tarn\nlet r: Float\n```");
    assert_eq!(
        editor.hover(f, "doc =", 0),
        "```tarn\nlet doc: Result[Json, Str]\n```"
    );
    // A function, with the comment above its declaration.
    assert_eq!(
        editor.hover(f, "area(shape)", 0),
        "```tarn\nfn area(shape: Shape) -> Float\n```\n\nThe area of a shape,\nin square units."
    );
    // The declaration itself answers too.
    assert_eq!(
        editor.hover(f, "area(shape: Shape)", 0),
        "```tarn\nfn area(shape: Shape) -> Float\n```\n\nThe area of a shape,\nin square units."
    );
    // A function of another module, through `use` and by its full name.
    assert_eq!(
        editor.hover(f, "scale(origin", 0),
        "```tarn\nfn scale(p: Point, by: Int) -> Point\n```\n\nMoves a point away from the origin."
    );
    assert_eq!(
        editor.hover(f, "origin()", 0),
        "```tarn\nfn origin() -> Point\n```\n\nThe point everything is measured from."
    );
    // Methods and fields.
    assert_eq!(
        editor.hover(f, "bump()", 0),
        "```tarn\nfn Named.bump(self) -> Int\n```"
    );
    assert_eq!(
        editor.hover(f, "count += 1", 0),
        "```tarn\nvar count: Int\n```"
    );
    assert_eq!(editor.hover(f, "x} ", 0), "```tarn\nx: Int\n```");
    // Types, where they are used as types and where values are made.
    assert_eq!(
        editor.hover(f, "Shape) -> Float", 0),
        "```tarn\nenum Shape {\n  Circle(Float)\n  Rect(Float, Float)\n  Dot\n}\n```"
    );
    assert_eq!(
        editor.hover(f, "Point = geometry", 0),
        "```tarn\nstruct Point {\n  pub x: Int\n  pub y: Int\n}\n```"
    );
    assert_eq!(
        editor.hover(f, "Named(name:", 0),
        "```tarn\nstruct Named {\n  name: Str\n  var count: Int\n}\n```\n\nA named thing."
    );
    // Variants, in an expression and in a pattern.
    assert_eq!(
        editor.hover(f, "Circle(1.0)", 0),
        "```tarn\nCircle(Float)\n```\n\na variant of `Shape`\n\nRound."
    );
    assert_eq!(
        editor.hover(f, "Rect(w, h)", 0),
        "```tarn\nRect(Float, Float)\n```\n\na variant of `Shape`"
    );
    // Constants and modules.
    assert_eq!(
        editor.hover(f, "limit)", 0),
        "```tarn\nlet limit: Int = 100\n```\n\nThe largest number of shapes in a drawing."
    );
    assert_eq!(
        editor.hover(f, "geometry.origin", 0),
        "```tarn\nmodule geometry\n```\n\nPoints on a grid."
    );
    assert!(
        editor
            .hover(f, "json.parse", 0)
            .starts_with("```tarn\nmodule std.json\n```"),
    );
    // The standard library is hovered over like anything else.
    assert!(
        editor
            .hover(f, "parse(\"[1]\")", 0)
            .starts_with("```tarn\nfn parse(text: Str) -> Result[Json, Str]\n```"),
        "{}",
        editor.hover(f, "parse(\"[1]\")", 0)
    );
    assert!(
        editor
            .hover(f, "print(\"{total}", 0)
            .starts_with("```tarn\nfn Out.print(self, text: Str)\n```"),
        "{}",
        editor.hover(f, "print(\"{total}", 0)
    );
    // Nothing to say about a keyword, a literal or empty space.
    assert_eq!(editor.hover(f, "match shape", 0), "");
    assert_eq!(editor.hover(f, "3.14", 0), "");
    assert_eq!(editor.hover(f, "\n\nuse std.json", 0), "");
}

#[test]
fn a_hover_names_the_range_it_is_about() {
    let mut editor = shapes();
    let params = editor.at("shapes.tarn", "area(shape)", 0, 2);
    let result = editor.request("textDocument/hover", params);
    assert_eq!(slice(SHAPES, result.get("range")), "area");
    assert_eq!(
        result.get("contents").get("kind").as_str(),
        Some("markdown")
    );
}

#[test]
fn definitions_are_found_in_this_file_and_in_others() {
    let mut editor = shapes();
    let f = "shapes.tarn";
    let here = |name: &str| Some((f.to_string(), name.to_string()));
    let there = |name: &str| Some(("geometry.tarn".to_string(), name.to_string()));
    // Each answer is the name at the declaration.
    assert_eq!(editor.definition(f, "area(shape)", 0), here("area"));
    assert_eq!(editor.definition(f, "total +=", 0), here("total"));
    assert_eq!(editor.definition(f, "shape)", 0), here("shape"));
    assert_eq!(editor.definition(f, "Shape) -> Float", 0), here("Shape"));
    assert_eq!(editor.definition(f, "Shape.Circle", 0), here("Shape"));
    assert_eq!(editor.definition(f, "Circle(1.0)", 0), here("Circle"));
    assert_eq!(editor.definition(f, "Rect(w, h)", 0), here("Rect"));
    assert_eq!(editor.definition(f, "Named(name:", 0), here("Named"));
    assert_eq!(editor.definition(f, "Named.bump", 0), here("Named"));
    assert_eq!(editor.definition(f, "bump()", 0), here("bump"));
    assert_eq!(editor.definition(f, "count += 1", 0), here("count"));
    assert_eq!(editor.definition(f, "limit)", 0), here("limit"));
    assert_eq!(editor.definition(f, "scale(origin", 0), there("scale"));
    assert_eq!(editor.definition(f, "origin()", 0), there("origin"));
    assert_eq!(editor.definition(f, "Point = geometry", 0), there("Point"));
    assert_eq!(editor.definition(f, "Point, scale}", 0), there("Point"));
    assert_eq!(editor.definition(f, "x} ", 0), there("x"));
    // A module is its file, from the first character.
    assert_eq!(editor.definition(f, "geometry.origin", 0), there(""));
    // The line of a declaration is where the cursor should land.
    let params = editor.at(f, "area(shape)", 0, 1);
    let result = editor.request("textDocument/definition", params);
    assert_eq!(
        result.get("range").get("start"),
        &obj([("line", num(24)), ("character", num(3))])
    );
    // No definition where there is no name.
    assert_eq!(editor.definition(f, "3.14", 0), None);
    assert_eq!(editor.definition(f, "match shape", 0), None);
}

#[test]
fn the_standard_library_can_be_visited() {
    let mut editor = shapes();
    let (file, name) = editor
        .definition("shapes.tarn", "parse(\"[1]\")", 0)
        .expect("`json.parse` has a definition");
    assert_eq!(name, "parse");
    assert!(file.ends_with("/std/json.tarn"), "{file}");
    let path = file.strip_prefix("file://").expect("a file");
    let source = std::fs::read_to_string(path).expect("the copy exists");
    assert!(source.contains("pub fn parse(text: Str) -> Result[Json, Str]"));

    let (file, name) = editor
        .definition("shapes.tarn", "len()", 0)
        .expect("`Str.len` has a definition");
    assert_eq!(name, "len");
    assert!(file.ends_with("/std/prelude.tarn"), "{file}");

    // Opening a file of the standard library brings no complaints about it.
    let content = std::fs::read_to_string(file.strip_prefix("file://").expect("a file"))
        .expect("the copy exists");
    let uri = file.clone();
    let published = editor.notify(
        "textDocument/didOpen",
        obj([(
            "textDocument",
            obj([
                ("uri", text(uri)),
                ("languageId", text("tarn")),
                ("version", num(1)),
                ("text", text(content)),
            ]),
        )]),
    );
    for (name, list) in published {
        assert!(list.is_empty(), "{name}: {:?}", messages(&list));
    }
}

#[test]
fn a_module_is_checked_as_part_of_the_program_that_imports_it() {
    let mut editor = Editor::new();
    let main = "use util\n\nfn main(w: World) {\n  w.out.print(util.greet(\"you\"))\n}\n";
    editor.on_disk(
        "util.tarn",
        "pub fn greet(name: Str) -> Str => \"hello, \" + nam\n",
    );
    // The mistake is in a file that is not open; it is reported for that
    // file.
    let published = editor.open("main.tarn", main);
    let of = |published: &[(String, Vec<Json>)], name: &str| -> Option<Vec<String>> {
        published
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, list)| messages(list))
    };
    assert_eq!(of(&published, "main.tarn"), Some(Vec::new()));
    let in_util = of(&published, "util.tarn").expect("diagnostics for util.tarn");
    assert_eq!(in_util.len(), 1, "{in_util:?}");
    assert!(in_util[0].starts_with("cannot find `nam`"), "{in_util:?}");

    // The module is opened and repaired in the editor, not on disk: the
    // program that imports it sees the editor's text.
    let unchanged = editor.open(
        "util.tarn",
        "pub fn greet(name: Str) -> Str => \"hello, \" + nam\n",
    );
    assert!(unchanged.is_empty(), "{unchanged:?}");
    let published = editor.change(
        "util.tarn",
        "pub fn greet(name: Str, loud: Bool) -> Str => \"hello, \" + name\n",
    );
    assert_eq!(of(&published, "util.tarn"), Some(Vec::new()));
    let in_main = of(&published, "main.tarn").expect("main.tarn is now wrong");
    assert_eq!(in_main.len(), 1, "{in_main:?}");
    assert!(in_main[0].contains("argument"), "{in_main:?}");

    // Hover and definition in the module work through the same program.
    assert_eq!(
        editor.hover("util.tarn", "name\n", 0),
        "```tarn\nlet name: Str\n```"
    );
    assert_eq!(
        editor.definition("main.tarn", "greet", 0),
        Some(("util.tarn".to_string(), "greet".to_string()))
    );

    // Closing the program takes its error off the screen and leaves the
    // module to be checked alone.
    let published = editor.close("main.tarn");
    assert_eq!(of(&published, "main.tarn"), Some(Vec::new()));
    assert_eq!(of(&published, "util.tarn"), None);
    assert!(
        editor
            .change("util.tarn", "pub fn greet() -> Int => \"no\"\n")
            .iter()
            .any(|(n, list)| n == "util.tarn" && list.len() == 1)
    );
    // And closing a file with errors takes its errors off the screen.
    assert_eq!(
        editor.close("util.tarn"),
        vec![("util.tarn".to_string(), Vec::new())]
    );
}

#[test]
fn a_module_in_a_directory_finds_the_program_above_it() {
    let mut editor = Editor::new();
    editor.on_disk(
        "app.tarn",
        "use lib.words\n\nfn main(w: World) {\n  w.out.print(words.shout(\"hi\"))\n}\n",
    );
    editor.on_disk("lib/marks.tarn", "pub fn mark() -> Str => \"!\"\n");
    let words =
        "use lib.marks\n\npub fn shout(text: Str) -> Str => text.to_upper() + marks.mark()\n";
    editor.on_disk("lib/words.tarn", words);
    // Alone, `lib/words.tarn` could not find `lib.marks`: module names
    // start at the directory of the main file, which is one level up.
    let published = editor.open("lib/words.tarn", words);
    assert_eq!(published, vec![("lib/words.tarn".to_string(), Vec::new())]);
    assert_eq!(
        editor.definition("lib/words.tarn", "mark()", 0),
        Some(("lib/marks.tarn".to_string(), "mark".to_string()))
    );
    // A real mistake in it is still reported.
    let published = editor.change(
        "lib/words.tarn",
        "use lib.marks\n\npub fn shout(text: Str) -> Str => text.to_upper() + marks.mark(1)\n",
    );
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].1.len(), 1, "{:?}", messages(&published[0].1));

    // With no program above it, the missing module is an error.
    let mut alone = Editor::new();
    let published = alone.open("lib/words.tarn", words);
    let all = messages(&published[0].1);
    assert!(
        all.iter().any(|m| m.starts_with("cannot find module")),
        "{all:?}"
    );
}

#[test]
fn a_document_is_formatted_on_request() {
    let mut editor = Editor::new();
    let messy = "fn   main( w:World ){\n      w.out.print( \"é\" )\n}";
    editor.open("main.tarn", messy);
    let params = obj([
        (
            "textDocument",
            obj([("uri", text(editor.uri("main.tarn")))]),
        ),
        (
            "options",
            obj([("tabSize", num(2)), ("insertSpaces", Json::Bool(true))]),
        ),
    ]);
    let edits = editor.request("textDocument/formatting", params.clone());
    let edits = edits.as_arr();
    assert_eq!(edits.len(), 1);
    assert_eq!(
        edits[0].get("newText").as_str(),
        Some("fn main(w: World) {\n  w.out.print(\"é\")\n}\n")
    );
    // The edit replaces the whole text.
    assert_eq!(
        edits[0].get("range"),
        &obj([
            ("start", obj([("line", num(0)), ("character", num(0))])),
            ("end", obj([("line", num(2)), ("character", num(1))])),
        ])
    );
    // Tidy text needs no edit; broken text is left alone.
    editor.change(
        "main.tarn",
        "fn main(w: World) {\n  w.out.print(\"é\")\n}\n",
    );
    assert_eq!(
        editor.request("textDocument/formatting", params.clone()),
        Json::Arr(Vec::new())
    );
    editor.change("main.tarn", "fn main(w: World) {\n  w.out.print(\n}\n");
    assert_eq!(
        editor.request("textDocument/formatting", params),
        Json::Null
    );
}

#[test]
fn the_outline_lists_what_a_file_declares() {
    let mut editor = shapes();
    let params = obj([(
        "textDocument",
        obj([("uri", text(editor.uri("shapes.tarn")))]),
    )]);
    let symbols = editor.request("textDocument/documentSymbol", params);
    let outline: Vec<(String, usize, Vec<String>)> = symbols
        .as_arr()
        .iter()
        .map(|s| {
            // The name's range lies inside the whole range and holds the
            // name.
            let name = s.get("name").as_str().unwrap_or("").to_string();
            let chosen = slice(SHAPES, s.get("selectionRange"));
            assert!(name.ends_with(&chosen), "{name} / {chosen}");
            assert!(slice(SHAPES, s.get("range")).contains(&chosen));
            (
                name,
                s.get("kind").as_usize().unwrap_or(0),
                s.get("children")
                    .as_arr()
                    .iter()
                    .map(|c| c.get("name").as_str().unwrap_or("").to_string())
                    .collect(),
            )
        })
        .collect();
    let strs = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    assert_eq!(
        outline,
        vec![
            ("limit".to_string(), 14, strs(&[])),
            ("Shape".to_string(), 10, strs(&["Circle", "Rect", "Dot"])),
            ("Named".to_string(), 23, strs(&["name", "count"])),
            ("area".to_string(), 12, strs(&[])),
            ("Named.bump".to_string(), 6, strs(&[])),
            ("main".to_string(), 12, strs(&[])),
        ]
    );
}

#[test]
fn odd_requests_are_answered_without_fuss() {
    let mut editor = shapes();
    let uri = editor.uri("shapes.tarn");
    let doc = || obj([("uri", text(uri.clone()))]);
    // Positions far outside the text, and requests with parts missing.
    for params in [
        obj([
            ("textDocument", doc()),
            (
                "position",
                obj([("line", num(100_000)), ("character", num(0))]),
            ),
        ]),
        obj([
            ("textDocument", doc()),
            (
                "position",
                obj([("line", num(3)), ("character", num(100_000))]),
            ),
        ]),
        obj([
            ("textDocument", doc()),
            (
                "position",
                obj([("line", Json::Num(-1.0)), ("character", text("x"))]),
            ),
        ]),
        obj([("textDocument", doc())]),
        obj([(
            "textDocument",
            obj([("uri", text("file:///no/such/file.tarn"))]),
        )]),
        obj([]),
        Json::Null,
        Json::Arr(Vec::new()),
    ] {
        for method in [
            "textDocument/hover",
            "textDocument/definition",
            "textDocument/formatting",
            "textDocument/documentSymbol",
        ] {
            // `request` fails the test on an error response.
            editor.request(method, params.clone());
        }
    }
    // Notifications with parts missing change nothing.
    for method in [
        "textDocument/didOpen",
        "textDocument/didChange",
        "textDocument/didClose",
        "textDocument/didSave",
    ] {
        for params in [obj([]), Json::Null, obj([("textDocument", obj([]))])] {
            let published = editor.notify(method, params);
            assert!(published.is_empty(), "{method}: {published:?}");
        }
    }
    // A document that was never saved has no file name.
    let published = editor.notify(
        "textDocument/didOpen",
        obj([(
            "textDocument",
            obj([
                ("uri", text("untitled:Untitled-1")),
                ("text", text("fn main(w: World) {\n  w.out.print(1)\n}\n")),
            ]),
        )]),
    );
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].0, "untitled:Untitled-1");
    assert_eq!(published[0].1.len(), 1);
    // The example is still understood after all that.
    assert_eq!(
        editor.hover("shapes.tarn", "total +=", 0),
        "```tarn\nvar total: Float\n```"
    );
}

/// Writes one message the way the protocol frames it.
fn frame(message: &Json) -> Vec<u8> {
    let body = message.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// Splits the server's output into its messages.
fn unframe(mut bytes: &[u8]) -> Vec<Json> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let head = bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("a header ends with an empty line");
        let header = std::str::from_utf8(&bytes[..head]).expect("an ASCII header");
        let length: usize = header
            .strip_prefix("Content-Length: ")
            .expect("the header is Content-Length")
            .parse()
            .expect("a length");
        let body = &bytes[head + 4..head + 4 + length];
        out.push(Json::parse(std::str::from_utf8(body).expect("UTF-8")).expect("JSON"));
        bytes = &bytes[head + 4 + length..];
    }
    out
}

#[test]
fn tarn_lsp_serves_an_editor_over_its_standard_streams() {
    let source = "fn double(n: Int) -> Int => n * 2\n\nfn main(w: World) {\n  w.out.print(str(double(\"é\")))\n}\n";
    let uri = "file:///somewhere/main.tarn";
    let mut input = Vec::new();
    for message in [
        obj([
            ("jsonrpc", text("2.0")),
            ("id", num(1)),
            ("method", text("initialize")),
            ("params", obj([("capabilities", obj([]))])),
        ]),
        obj([("jsonrpc", text("2.0")), ("method", text("initialized"))]),
        obj([
            ("jsonrpc", text("2.0")),
            ("method", text("textDocument/didOpen")),
            (
                "params",
                obj([(
                    "textDocument",
                    obj([("uri", text(uri)), ("text", text(source))]),
                )]),
            ),
        ]),
        obj([
            ("jsonrpc", text("2.0")),
            ("id", num(2)),
            ("method", text("textDocument/hover")),
            (
                "params",
                obj([
                    ("textDocument", obj([("uri", text(uri))])),
                    ("position", obj([("line", num(3)), ("character", num(20))])),
                ]),
            ),
        ]),
    ] {
        input.extend(frame(&message));
    }
    // Something that is not JSON gets an error and does no harm.
    input.extend(b"Content-Length: 5\r\n\r\n{oops");
    for message in [
        obj([
            ("jsonrpc", text("2.0")),
            ("id", num(3)),
            ("method", text("shutdown")),
        ]),
        obj([("jsonrpc", text("2.0")), ("method", text("exit"))]),
    ] {
        input.extend(frame(&message));
    }

    let mut child = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .args(["lsp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tarn starts");
    child
        .stdin
        .take()
        .expect("a pipe")
        .write_all(&input)
        .expect("the server reads its input");
    let output = child.wait_with_output().expect("tarn ends");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answers = unframe(&output.stdout);
    assert_eq!(answers.len(), 5, "{answers:?}");
    assert_eq!(answers[0].get("id"), &num(1));
    assert!(!answers[0].get("result").get("capabilities").is_null());
    assert_eq!(
        answers[1].get("method").as_str(),
        Some("textDocument/publishDiagnostics")
    );
    assert_eq!(answers[1].get("params").get("uri").as_str(), Some(uri));
    let list = answers[1].get("params").get("diagnostics").as_arr();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(
        list[0].get("range"),
        &obj([
            ("start", obj([("line", num(3)), ("character", num(25))])),
            ("end", obj([("line", num(3)), ("character", num(28))])),
        ])
    );
    assert_eq!(
        answers[2]
            .get("result")
            .get("contents")
            .get("value")
            .as_str(),
        Some("```tarn\nfn double(n: Int) -> Int\n```")
    );
    assert_eq!(answers[3].get("error").get("code"), &Json::Num(-32700.0));
    assert_eq!(answers[4].get("id"), &num(3));

    // The input ending without `exit` is not an orderly end.
    let mut child = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("tarn starts");
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("tarn ends");
    assert_eq!(output.status.code(), Some(1));

    let output = Command::new(env!("CARGO_BIN_EXE_tarn"))
        .args(["lsp", "--port", "1"])
        .output()
        .expect("tarn runs");
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "tarn lsp: unknown option `--port`\n"
    );
}
