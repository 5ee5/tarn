//! The language server, `tarn lsp`: errors as you type, what a name is, and
//! where it is declared, for any editor that speaks the Language Server
//! Protocol.
//!
//! The server keeps the text of the open documents and, after every change,
//! checks the programs they belong to with the same checker as `tarn check`.
//! There is no incremental analysis: a check of a program of a few thousand
//! lines takes a few milliseconds.
//!
//! A document is checked as a program of its own, unless another open
//! document imports it; then it is part of that program. A module that
//! cannot find its own imports when checked alone (one in a subdirectory,
//! whose imports are named from the directory of the main file) is looked
//! for in the programs of the directories above it.

pub mod json;

use crate::ast;
use crate::check::{self, Info};
use crate::diag::{Diagnostic, Severity};
use crate::parser;
use crate::source::{FileId, SourceFile, SourceMap, Span};
use json::{Json, num, obj, text};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};

/// Reads requests from `input` and writes the answers to `output` until the
/// client says `exit` or the input ends. Returns the exit status: 0 after an
/// orderly `shutdown`, 1 otherwise.
pub fn serve(input: &mut dyn BufRead, output: &mut dyn Write) -> io::Result<u8> {
    let mut server = Server::new();
    loop {
        let body = match read_message(input)? {
            Some(body) => body,
            None => return Ok(1),
        };
        let answers = match std::str::from_utf8(&body)
            .map_err(|e| e.to_string())
            .and_then(Json::parse)
        {
            Ok(message) => server.handle(&message),
            Err(e) => vec![error(
                Json::Null,
                -32700,
                &format!("not a JSON message: {e}"),
            )],
        };
        for answer in answers {
            let body = answer.to_string();
            write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())?;
        }
        output.flush()?;
        if let Some(status) = server.exit {
            return Ok(status);
        }
    }
}

/// One message: headers, an empty line, and as many bytes as the
/// `Content-Length` header says. `None` at the end of the input.
fn read_message(input: &mut dyn BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if length.is_some() {
                break;
            }
            // Empty lines between messages are harmless.
            continue;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
    // A message larger than this is not one an editor sends.
    let length = length.unwrap_or(0).min(256 << 20);
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(Some(body))
}

fn response(id: Json, result: Json) -> Json {
    obj([("jsonrpc", text("2.0")), ("id", id), ("result", result)])
}

fn error(id: Json, code: i32, message: &str) -> Json {
    obj([
        ("jsonrpc", text("2.0")),
        ("id", id),
        (
            "error",
            obj([("code", Json::Num(code as f64)), ("message", text(message))]),
        ),
    ])
}

fn notification(method: &str, params: Json) -> Json {
    obj([
        ("jsonrpc", text("2.0")),
        ("method", text(method)),
        ("params", params),
    ])
}

/// Where a file of a checked program came from.
#[derive(Clone, PartialEq)]
enum Origin {
    File(PathBuf),
    /// A module of the standard library, which is part of the toolchain:
    /// `std.json`.
    Std(String),
}

/// One checked program: a root file and the modules it imports.
struct Program {
    map: SourceMap,
    origins: Vec<Origin>,
    diags: Vec<Diagnostic>,
    info: Info,
}

impl Program {
    fn file_of(&self, path: &Path) -> Option<FileId> {
        self.origins
            .iter()
            .position(|o| matches!(o, Origin::File(p) if p == path))
            .map(|i| FileId(i as u32))
    }

    fn includes(&self, path: &Path) -> bool {
        self.file_of(path).is_some()
    }

    fn misses_a_module(&self) -> bool {
        self.diags
            .iter()
            .any(|d| d.message.starts_with("cannot find module"))
    }
}

pub struct Server {
    /// The open documents: path and text.
    docs: BTreeMap<PathBuf, String>,
    /// The URI the client used for a path, so that answers name the file
    /// exactly as the client does.
    uris: BTreeMap<PathBuf, String>,
    workspace: Option<PathBuf>,
    /// The checked programs, and which one each open document belongs to.
    programs: Vec<Program>,
    owner: BTreeMap<PathBuf, usize>,
    /// For a module that does not check alone: the program on disk that it
    /// is part of, once looked for.
    roots_on_disk: BTreeMap<PathBuf, Option<PathBuf>>,
    /// What was last published for a file, to publish only changes.
    published: BTreeMap<PathBuf, String>,
    /// Where copies of the standard library's sources are put, for "go to
    /// definition" to have a file to go to.
    std_dir: PathBuf,
    initialized: bool,
    shutdown: bool,
    pub exit: Option<u8>,
}

impl Default for Server {
    fn default() -> Server {
        Server::new()
    }
}

impl Server {
    pub fn new() -> Server {
        Server {
            docs: BTreeMap::new(),
            uris: BTreeMap::new(),
            workspace: None,
            programs: Vec::new(),
            owner: BTreeMap::new(),
            roots_on_disk: BTreeMap::new(),
            published: BTreeMap::new(),
            std_dir: std::env::temp_dir().join(format!("tarn-{}-std", env!("CARGO_PKG_VERSION"))),
            initialized: false,
            shutdown: false,
            exit: None,
        }
    }

    /// Handles one message and returns the messages to send back. Never
    /// panics: a failure inside becomes an error response.
    pub fn handle(&mut self, message: &Json) -> Vec<Json> {
        let id = message.get("id").clone();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::stack::with_deep_stack(|| self.dispatch(message))
        }));
        match caught {
            Ok(answers) => answers,
            Err(_) if id.is_null() => Vec::new(),
            Err(_) => vec![error(
                id,
                -32603,
                "the language server failed on this request",
            )],
        }
    }

    fn dispatch(&mut self, message: &Json) -> Vec<Json> {
        let id = message.get("id").clone();
        let params = message.get("params");
        let Some(method) = message.get("method").as_str() else {
            // A response to something the server asked; it asks nothing.
            return Vec::new();
        };
        let is_request = !id.is_null();
        if !self.initialized && is_request && method != "initialize" && method != "shutdown" {
            return vec![error(id, -32002, "`initialize` has to come first")];
        }
        if self.shutdown && is_request {
            return vec![error(id, -32600, "the server is shutting down")];
        }
        match method {
            "initialize" => {
                self.initialized = true;
                let root = params
                    .get("workspaceFolders")
                    .as_arr()
                    .first()
                    .map(|f| f.get("uri"))
                    .unwrap_or(params.get("rootUri"));
                self.workspace = root.as_str().map(uri_to_path);
                vec![response(id, capabilities())]
            }
            "shutdown" => {
                self.shutdown = true;
                vec![response(id, Json::Null)]
            }
            "exit" => {
                self.exit = Some(if self.shutdown { 0 } else { 1 });
                Vec::new()
            }
            "textDocument/didOpen" => {
                let doc = params.get("textDocument");
                let (Some(uri), Some(content)) =
                    (doc.get("uri").as_str(), doc.get("text").as_str())
                else {
                    return Vec::new();
                };
                let path = uri_to_path(uri);
                self.uris.insert(path.clone(), uri.to_string());
                self.docs.insert(path, content.to_string());
                self.roots_on_disk.clear();
                self.refresh()
            }
            "textDocument/didChange" => {
                let Some(uri) = params.get("textDocument").get("uri").as_str() else {
                    return Vec::new();
                };
                // The server asks for whole documents, so the last change
                // is the new text.
                let Some(content) = params
                    .get("contentChanges")
                    .as_arr()
                    .last()
                    .and_then(|c| c.get("text").as_str())
                else {
                    return Vec::new();
                };
                let path = uri_to_path(uri);
                self.uris.insert(path.clone(), uri.to_string());
                self.docs.insert(path, content.to_string());
                self.refresh()
            }
            "textDocument/didSave" | "workspace/didChangeWatchedFiles" => {
                // Files on disk changed: other programs may read them.
                self.roots_on_disk.clear();
                self.refresh()
            }
            "textDocument/didClose" => {
                if let Some(uri) = params.get("textDocument").get("uri").as_str() {
                    self.docs.remove(&uri_to_path(uri));
                }
                self.roots_on_disk.clear();
                self.refresh()
            }
            "textDocument/hover" => vec![response(id, self.hover(params).unwrap_or(Json::Null))],
            "textDocument/definition" => {
                vec![response(id, self.definition(params).unwrap_or(Json::Null))]
            }
            "textDocument/formatting" => {
                vec![response(id, self.formatting(params).unwrap_or(Json::Null))]
            }
            "textDocument/documentSymbol" => {
                vec![response(id, self.symbols(params).unwrap_or(Json::Null))]
            }
            _ if is_request => vec![error(
                id,
                -32601,
                &format!("the Tarn language server does not know `{method}`"),
            )],
            // Notifications the server has no use for.
            _ => Vec::new(),
        }
    }

    // ---- Checking ----

    fn text_of(&self, path: &Path) -> Option<String> {
        match self.docs.get(path) {
            Some(text) => Some(text.clone()),
            None => std::fs::read_to_string(path).ok(),
        }
    }

    /// Checks the program whose main file is `root`.
    fn analyse(&self, root: &Path) -> Option<Program> {
        let source = self.text_of(root)?;
        let dir = root.parent().map(Path::to_path_buf).unwrap_or_default();
        let load = |rel: &str| {
            let file = clean(&dir.join(rel));
            let text = self.text_of(&file)?;
            Some((file.display().to_string(), text))
        };
        let mut map = SourceMap::new();
        let checked = check::check(&mut map, &root.display().to_string(), &source, &load);
        let origins = (0..map.len())
            .map(|i| {
                let path = &map.file(FileId(i as u32)).path;
                match path.strip_prefix('<').and_then(|p| p.strip_suffix('>')) {
                    Some(name) => Origin::Std(name.to_string()),
                    None => Origin::File(PathBuf::from(path)),
                }
            })
            .collect();
        Some(Program {
            map,
            origins,
            diags: checked.diags,
            info: checked.info,
        })
    }

    /// Looks in the directories above a module for the program it is part of.
    fn root_on_disk(&self, doc: &Path) -> Option<(PathBuf, Program)> {
        const LEVELS: usize = 4;
        const FILES: usize = 40;
        let home = doc.parent()?;
        for dir in home.ancestors().skip(1).take(LEVELS) {
            if let Some(workspace) = &self.workspace
                && !dir.starts_with(workspace)
            {
                break;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "tarn") && p.is_file())
                .collect();
            files.sort();
            for file in files.into_iter().take(FILES) {
                if let Some(program) = self.analyse(&file)
                    && program.includes(doc)
                {
                    return Some((file, program));
                }
            }
        }
        None
    }

    /// Checks everything again and returns the diagnostics that changed.
    fn refresh(&mut self) -> Vec<Json> {
        let docs: Vec<PathBuf> = self.docs.keys().cloned().collect();
        let mut programs: Vec<Program> = Vec::new();
        let mut index: BTreeMap<PathBuf, usize> = BTreeMap::new();
        for doc in &docs {
            if let Some(program) = self.analyse(doc) {
                index.insert(doc.clone(), programs.len());
                programs.push(program);
            }
        }
        let mut owner: BTreeMap<PathBuf, usize> = BTreeMap::new();
        for doc in &docs {
            let Some(&own) = index.get(doc) else {
                continue;
            };
            // Climb to the open document that imports this one, as long as
            // there is one.
            let mut current = doc.clone();
            let mut seen = BTreeSet::new();
            loop {
                seen.insert(current.clone());
                let here = index[&current];
                let above = docs.iter().find(|other| {
                    !seen.contains(*other)
                        && index.get(*other).is_some_and(|&o| {
                            programs[o].includes(&current) && !programs[here].includes(other)
                        })
                });
                match above {
                    Some(other) => current = other.clone(),
                    None => break,
                }
            }
            let mut chosen = index[&current];
            if chosen == own && programs[own].misses_a_module() {
                let known = self.roots_on_disk.get(doc).cloned();
                let found = match known {
                    Some(Some(root)) => self
                        .analyse(&root)
                        .filter(|p| p.includes(doc))
                        .map(|p| (root, p))
                        .or_else(|| self.root_on_disk(doc)),
                    Some(None) => None,
                    None => self.root_on_disk(doc),
                };
                match found {
                    Some((root, program)) => {
                        self.roots_on_disk.insert(doc.clone(), Some(root));
                        chosen = programs.len();
                        programs.push(program);
                    }
                    None => {
                        self.roots_on_disk.insert(doc.clone(), None);
                    }
                }
            }
            owner.insert(doc.clone(), chosen);
        }

        // The diagnostics of each file, from the programs in use.
        let mut found: BTreeMap<PathBuf, Vec<Json>> = BTreeMap::new();
        for doc in &docs {
            found.entry(doc.clone()).or_default();
        }
        let used: BTreeSet<usize> = owner.values().copied().collect();
        for &p in &used {
            let program = &programs[p];
            for d in &program.diags {
                let Origin::File(path) = &program.origins[d.span.file.0 as usize] else {
                    continue;
                };
                if path.starts_with(&self.std_dir) {
                    continue;
                }
                let shown = self.diagnostic(program, d);
                let list = found.entry(path.clone()).or_default();
                if !list.contains(&shown) {
                    list.push(shown);
                }
            }
        }
        self.programs = programs;
        self.owner = owner;

        let mut out = Vec::new();
        let gone: Vec<PathBuf> = self
            .published
            .keys()
            .filter(|p| !found.contains_key(*p))
            .cloned()
            .collect();
        for path in gone {
            // A file that showed nothing has nothing to take away.
            if self.published.remove(&path).as_deref() == Some("[]") {
                continue;
            }
            out.push(notification(
                "textDocument/publishDiagnostics",
                obj([
                    ("uri", text(self.uri_of(&path))),
                    ("diagnostics", Json::Arr(Vec::new())),
                ]),
            ));
        }
        for (path, list) in found {
            let list = Json::Arr(list);
            let shown = list.to_string();
            if self.published.get(&path) == Some(&shown) {
                continue;
            }
            self.published.insert(path.clone(), shown);
            out.push(notification(
                "textDocument/publishDiagnostics",
                obj([("uri", text(self.uri_of(&path))), ("diagnostics", list)]),
            ));
        }
        out
    }

    fn diagnostic(&self, program: &Program, d: &Diagnostic) -> Json {
        let mut message = d.message.clone();
        if !d.label.is_empty() {
            message.push_str(&format!("\n{}", d.label));
        }
        let mut related = Vec::new();
        for note in &d.notes {
            match note.span.and_then(|s| self.location(program, s)) {
                Some(location) => related.push(obj([
                    ("location", location),
                    ("message", text(note.text.clone())),
                ])),
                None => message.push_str(&format!("\nnote: {}", note.text)),
            }
        }
        if let Some(help) = &d.help {
            message.push_str(&format!("\nhelp: {help}"));
        }
        let mut members = vec![
            (
                "range".to_string(),
                range(program.map.file(d.span.file), d.span),
            ),
            (
                "severity".to_string(),
                num(match d.severity {
                    Severity::Error => 1,
                    Severity::Warning => 2,
                }),
            ),
            ("source".to_string(), text("tarn")),
            ("message".to_string(), text(message)),
        ];
        if !related.is_empty() {
            members.push(("relatedInformation".to_string(), Json::Arr(related)));
        }
        Json::Obj(members)
    }

    // ---- Requests about a position ----

    fn uri_of(&self, path: &Path) -> String {
        match self.uris.get(path) {
            Some(uri) => uri.clone(),
            None => path_to_uri(path),
        }
    }

    /// The place of a span as the protocol wants it. A span in the standard
    /// library is in a copy of the source that is written when first asked
    /// for.
    fn location(&self, program: &Program, span: Span) -> Option<Json> {
        let path = match &program.origins[span.file.0 as usize] {
            Origin::File(path) => path.clone(),
            Origin::Std(name) => {
                let source = &program.map.file(span.file).text;
                let file = name.strip_prefix("std.").unwrap_or(name);
                let path = self.std_dir.join("std").join(format!("{file}.tarn"));
                if std::fs::read_to_string(&path).ok().as_deref() != Some(source) {
                    std::fs::create_dir_all(path.parent()?).ok()?;
                    std::fs::write(&path, source).ok()?;
                }
                path
            }
        };
        Some(obj([
            ("uri", text(self.uri_of(&path))),
            ("range", range(program.map.file(span.file), span)),
        ]))
    }

    /// The program an open document belongs to, the document's file in it,
    /// and the offset the request is about.
    fn target(&self, params: &Json) -> Option<(&Program, FileId, u32)> {
        let uri = params.get("textDocument").get("uri").as_str()?;
        let path = uri_to_path(uri);
        let program = &self.programs[*self.owner.get(&path)?];
        let file = program.file_of(&path)?;
        let position = params.get("position");
        let offset = offset(
            program.map.file(file),
            position.get("line").as_usize()?,
            position.get("character").as_usize()?,
        );
        Some((program, file, offset))
    }

    fn hover(&self, params: &Json) -> Option<Json> {
        let (program, file, at) = self.target(params)?;
        let info = &program.info;
        let best = [
            smallest(&info.hovers, file, at).map(|e| e.0),
            smallest(&info.refs, file, at).map(|e| e.0),
            smallest(&info.decls, file, at).map(|e| e.0),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|s| s.hi - s.lo)?;
        let decl = info
            .refs
            .iter()
            .find(|(s, _)| *s == best)
            .map(|(_, d)| *d)
            .or_else(|| info.decls.iter().find(|(s, _)| *s == best).map(|(s, _)| *s));
        let declared = decl.and_then(|d| info.decls.iter().find(|(s, _)| *s == d));
        let described = info
            .hovers
            .iter()
            .find(|(s, _)| *s == best)
            .or(declared)
            .map(|(_, t)| t.as_str())?;
        // A description is code, then perhaps a line of prose.
        let (code, prose) = described.split_once("\n\n").unwrap_or((described, ""));
        let mut value = format!("```tarn\n{code}\n```");
        if !prose.is_empty() {
            value.push_str(&format!("\n\n{prose}"));
        }
        // The comment above a declaration is its documentation.
        if let Some((span, _)) = declared {
            let docs = comment_above(program.map.file(span.file), *span);
            if !docs.is_empty() {
                value.push_str(&format!("\n\n{docs}"));
            }
        }
        Some(obj([
            (
                "contents",
                obj([("kind", text("markdown")), ("value", text(value))]),
            ),
            ("range", range(program.map.file(file), best)),
        ]))
    }

    fn definition(&self, params: &Json) -> Option<Json> {
        let (program, file, at) = self.target(params)?;
        let (_, decl) = smallest(&program.info.refs, file, at)?;
        self.location(program, *decl)
    }

    fn formatting(&self, params: &Json) -> Option<Json> {
        let uri = params.get("textDocument").get("uri").as_str()?;
        let source = self.docs.get(&uri_to_path(uri))?;
        // A file with syntax errors is left alone.
        let formatted = crate::fmt::format_source(source).ok()?;
        if formatted == *source {
            return Some(Json::Arr(Vec::new()));
        }
        let file = SourceFile::new("", source.as_str());
        let whole = Span::new(FileId(0), 0, source.len());
        Some(Json::Arr(vec![obj([
            ("range", range(&file, whole)),
            ("newText", text(formatted)),
        ])]))
    }

    /// The outline of a document: its functions, types, constants and tests.
    fn symbols(&self, params: &Json) -> Option<Json> {
        const FUNCTION: usize = 12;
        const METHOD: usize = 6;
        const STRUCT: usize = 23;
        const ENUM: usize = 10;
        const CONSTANT: usize = 14;
        const FIELD: usize = 8;
        const VARIANT: usize = 22;
        let uri = params.get("textDocument").get("uri").as_str()?;
        let source = self.docs.get(&uri_to_path(uri))?;
        let file = SourceFile::new("", source.as_str());
        let parsed = parser::parse(FileId(0), source);
        let symbol = |name: String, kind: usize, whole: Span, at: Span, children: Vec<Json>| {
            // The protocol wants the name's range inside the whole range.
            let at = if whole.lo <= at.lo && at.hi <= whole.hi {
                at
            } else {
                whole
            };
            let mut members = vec![
                ("name".to_string(), text(name)),
                ("kind".to_string(), num(kind)),
                ("range".to_string(), range(&file, whole)),
                ("selectionRange".to_string(), range(&file, at)),
            ];
            if !children.is_empty() {
                members.push(("children".to_string(), Json::Arr(children)));
            }
            Json::Obj(members)
        };
        let mut out = Vec::new();
        for item in &parsed.module.items {
            match &item.kind {
                ast::ItemKind::Use(_) => {}
                ast::ItemKind::Fn(f) => {
                    // A function whose name could not be read has none.
                    if f.name.name.is_empty() {
                        continue;
                    }
                    let (name, kind) = match &f.owner {
                        Some(owner) => (format!("{}.{}", owner.name.name, f.name.name), METHOD),
                        None => (f.name.name.clone(), FUNCTION),
                    };
                    out.push(symbol(name, kind, item.span, f.name.span, Vec::new()));
                }
                ast::ItemKind::Struct(s) => {
                    let fields = s
                        .fields
                        .iter()
                        .filter(|f| !f.name.name.is_empty())
                        .map(|f| {
                            symbol(f.name.name.clone(), FIELD, f.span, f.name.span, Vec::new())
                        })
                        .collect();
                    if !s.name.name.is_empty() {
                        out.push(symbol(
                            s.name.name.clone(),
                            STRUCT,
                            item.span,
                            s.name.span,
                            fields,
                        ));
                    }
                }
                ast::ItemKind::Enum(e) => {
                    let variants = e
                        .variants
                        .iter()
                        .filter(|v| !v.name.name.is_empty())
                        .map(|v| {
                            symbol(
                                v.name.name.clone(),
                                VARIANT,
                                v.span,
                                v.name.span,
                                Vec::new(),
                            )
                        })
                        .collect();
                    if !e.name.name.is_empty() {
                        out.push(symbol(
                            e.name.name.clone(),
                            ENUM,
                            item.span,
                            e.name.span,
                            variants,
                        ));
                    }
                }
                ast::ItemKind::Const(c) => {
                    if !c.name.name.is_empty() {
                        out.push(symbol(
                            c.name.name.clone(),
                            CONSTANT,
                            item.span,
                            c.name.span,
                            Vec::new(),
                        ));
                    }
                }
                ast::ItemKind::Test(t) => out.push(symbol(
                    format!("test \"{}\"", t.raw_name),
                    FUNCTION,
                    item.span,
                    t.name_span,
                    Vec::new(),
                )),
            }
        }
        Some(Json::Arr(out))
    }
}

fn capabilities() -> Json {
    obj([
        (
            "capabilities",
            obj([
                (
                    "textDocumentSync",
                    obj([
                        ("openClose", Json::Bool(true)),
                        // 1: the client sends the whole text on a change.
                        ("change", num(1)),
                        ("save", obj([])),
                    ]),
                ),
                ("hoverProvider", Json::Bool(true)),
                ("definitionProvider", Json::Bool(true)),
                ("documentFormattingProvider", Json::Bool(true)),
                ("documentSymbolProvider", Json::Bool(true)),
            ]),
        ),
        (
            "serverInfo",
            obj([
                ("name", text("tarn")),
                ("version", text(env!("CARGO_PKG_VERSION"))),
            ]),
        ),
    ])
}

/// The entry with the smallest span that contains the offset. The end of a
/// span counts: the cursor just behind a name is still on it.
fn smallest<T>(list: &[(Span, T)], file: FileId, at: u32) -> Option<&(Span, T)> {
    list.iter()
        .filter(|(s, _)| s.file == file && s.lo < s.hi && s.lo <= at && at <= s.hi)
        .min_by_key(|(s, _)| s.hi - s.lo)
}

/// The comment lines directly above the line of `span`, without their `//`.
/// For a span at the very start of a file, which stands for a module, the
/// comment the file begins with.
fn comment_above(file: &SourceFile, span: Span) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let strip = |line: &str| -> Option<String> {
        let rest = line.trim_start().strip_prefix("//")?;
        Some(rest.strip_prefix(' ').unwrap_or(rest).to_string())
    };
    if span.lo == span.hi && span.lo == 0 {
        let mut out = Vec::new();
        for i in 0..file.line_count() {
            match strip(file.line_text(i)) {
                Some(text) => out.push(text),
                None => break,
            }
        }
        return out.join("\n");
    }
    let mut line = file.line_index(span.lo);
    while line > 0 {
        line -= 1;
        let text = file.line_text(line);
        if text.trim_start().starts_with("//") {
            lines.push(text);
        } else {
            break;
        }
    }
    lines.reverse();
    lines
        .into_iter()
        .filter_map(strip)
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- Positions ----
//
// The protocol counts lines from zero and, within a line, UTF-16 code
// units. The compiler counts bytes from the start of the file.

/// The byte offset of a position. A position past the end of its line is the
/// end of the line; one past the last line is the end of the file.
fn offset(file: &SourceFile, line: usize, character: usize) -> u32 {
    if line >= file.line_count() {
        return file.text.len() as u32;
    }
    let mut units = 0;
    let mut bytes = 0;
    for c in file.line_text(line).chars() {
        if units >= character {
            break;
        }
        units += c.len_utf16();
        bytes += c.len_utf8();
    }
    file.line_start(line) + bytes as u32
}

fn position(file: &SourceFile, offset: u32) -> Json {
    let mut at = (offset as usize).min(file.text.len());
    while !file.text.is_char_boundary(at) {
        at -= 1;
    }
    let line = file.line_index(at as u32);
    let start = file.line_start(line) as usize;
    let units: usize = file.text[start..at].chars().map(char::len_utf16).sum();
    obj([("line", num(line)), ("character", num(units))])
}

fn range(file: &SourceFile, span: Span) -> Json {
    obj([
        ("start", position(file, span.lo)),
        ("end", position(file, span.hi.max(span.lo))),
    ])
}

// ---- Paths and URIs ----

/// A path without `.` and `..`, so that two names of one file are equal.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The path a `file:` URI names. Any other URI (a document that was never
/// saved) is kept as it is: it names no file, and nothing can import it.
fn uri_to_path(uri: &str) -> PathBuf {
    let Some(rest) = uri.strip_prefix("file://") else {
        return PathBuf::from(uri);
    };
    // After the two slashes comes a host name, nearly always empty.
    let path = match rest.find('/') {
        Some(i) => &rest[i..],
        None => rest,
    };
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    clean(Path::new(&String::from_utf8_lossy(&out).into_owned()))
}

fn path_to_uri(path: &Path) -> String {
    let shown = path.to_string_lossy();
    if !path.is_absolute() {
        // Not a file: the URI of an unsaved document, kept by `uri_to_path`.
        return shown.into_owned();
    }
    let mut out = String::from("file://");
    for b in shown.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_units() {
        // `é` is two bytes and one unit; `😀` is four bytes and two units.
        let file = SourceFile::new("t", "ab\né😀x\n");
        assert_eq!(offset(&file, 0, 0), 0);
        assert_eq!(offset(&file, 0, 2), 2);
        assert_eq!(offset(&file, 0, 99), 2);
        assert_eq!(offset(&file, 1, 0), 3);
        assert_eq!(offset(&file, 1, 1), 5);
        assert_eq!(offset(&file, 1, 3), 9);
        assert_eq!(offset(&file, 1, 4), 10);
        assert_eq!(offset(&file, 9, 0), 11);
        for (at, line, character) in [(0, 0, 0), (2, 0, 2), (3, 1, 0), (5, 1, 1), (9, 1, 3)] {
            assert_eq!(
                position(&file, at),
                obj([("line", num(line)), ("character", num(character))])
            );
            assert_eq!(offset(&file, line, character), at);
        }
        // An offset inside a character is the start of the character.
        assert_eq!(position(&file, 7), position(&file, 5));
    }

    #[test]
    fn uris_and_paths_convert_both_ways() {
        let path = uri_to_path("file:///home/a%20b/x%C3%A9.tarn");
        assert_eq!(path, PathBuf::from("/home/a b/xé.tarn"));
        assert_eq!(path_to_uri(&path), "file:///home/a%20b/x%C3%A9.tarn");
        assert_eq!(
            uri_to_path("file:///a/./b/../c.tarn"),
            PathBuf::from("/a/c.tarn")
        );
        assert_eq!(
            uri_to_path("file://localhost/a.tarn"),
            PathBuf::from("/a.tarn")
        );
        assert_eq!(uri_to_path("file:///a%2"), PathBuf::from("/a%2"));
        assert_eq!(uri_to_path("file:///a%zz"), PathBuf::from("/a%zz"));
        let unsaved = uri_to_path("untitled:Untitled-1");
        assert_eq!(path_to_uri(&unsaved), "untitled:Untitled-1");
    }

    #[test]
    fn messages_are_framed_by_their_length() {
        let mut input: &[u8] =
            b"Content-Length: 2\r\nContent-Type: x\r\n\r\n{}\r\ncontent-length:4\r\n\r\nnull";
        assert_eq!(read_message(&mut input).unwrap(), Some(b"{}".to_vec()));
        assert_eq!(read_message(&mut input).unwrap(), Some(b"null".to_vec()));
        assert_eq!(read_message(&mut input).unwrap(), None);
    }
}
