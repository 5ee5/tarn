//! The type checker: from syntax trees to a checked program.
//!
//! The work is done in passes over all modules of a program:
//!
//! 1. load and parse every module reachable through `use`;
//! 2. declare types, functions and constants by name;
//! 3. resolve imports;
//! 4. resolve the types in signatures;
//! 5. evaluate constants;
//! 6. check function bodies, which also produces the [`hir`] the backends run.

mod body;
mod call;
mod consts;
mod exhaust;
mod expr;
pub mod infer;
mod instances;
mod large;
mod pat;

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast;
use crate::diag::Diagnostic;
use crate::hir::{self, FnId, Intrinsic};
use crate::source::{FileId, SourceMap, Span};
use crate::types::{AdtId, Ty};

pub use consts::ConstVal;

/// The standard library, compiled into the tool.
pub const STD: &[(&str, &str)] = &[
    ("std.prelude", include_str!("../../std/prelude.tarn")),
    ("std.world", include_str!("../../std/world.tarn")),
    ("std.json", include_str!("../../std/json.tarn")),
    ("std.path", include_str!("../../std/path.tarn")),
    ("std.args", include_str!("../../std/args.tarn")),
    ("std.char", include_str!("../../std/char.tarn")),
];

const PRELUDE: usize = 0;
const WORLD: usize = 1;
const ROOT: usize = 2;

/// Types that are not declared in Tarn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    Int,
    Float,
    Bool,
    Str,
    List,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeDef {
    Adt(AdtId),
    Builtin(Builtin),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueDef {
    Fn(FnId),
    Const(u32),
}

/// The types that can own methods.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Head {
    Int,
    Float,
    Bool,
    Str,
    List,
    Adt(AdtId),
}

#[derive(Clone, Copy)]
enum ItemRef {
    None,
    Adt(AdtId),
    Fn(FnId),
    Const,
}

pub struct Module {
    /// `main`, `util.text`, `std.prelude`.
    pub name: String,
    pub file: FileId,
    pub is_std: bool,
    ast: Rc<ast::Module>,
    items: Vec<ItemRef>,
    /// Where the parser reported errors; bodies there are not checked.
    broken: Vec<Span>,
    pub types: HashMap<String, TypeDef>,
    pub values: HashMap<String, ValueDef>,
    pub use_types: HashMap<String, TypeDef>,
    pub use_values: HashMap<String, ValueDef>,
    pub use_modules: HashMap<String, usize>,
}

/// The signature of a declared function.
pub struct Sig {
    pub name: String,
    /// With the owner: `Stack.push`.
    pub qual: String,
    pub module: usize,
    pub public: bool,
    pub owner: Option<Head>,
    pub owner_params: usize,
    pub type_params: Vec<Rc<str>>,
    pub params: Vec<Ty>,
    pub param_names: Vec<String>,
    pub ret: Ty,
    pub is_method: bool,
    pub span: Span,
}

pub struct Const {
    pub module: usize,
    item: usize,
    pub name: String,
    pub span: Span,
    pub public: bool,
    /// 0: not evaluated, 1: being evaluated, 2: done.
    state: u8,
    pub value: Option<ConstVal>,
}

/// What an editor wants to know about a position in the source.
#[derive(Default)]
pub struct Info {
    /// A use of a name and where the name is defined.
    pub refs: Vec<(Span, Span)>,
    /// A piece of source and a description of it.
    pub hovers: Vec<(Span, String)>,
    /// The place where something is declared and a description of it:
    /// what to show for a use (see `refs`) that has no description of its
    /// own, and for the declaration itself.
    pub decls: Vec<(Span, String)>,
}

/// The limits of SPEC 16. The backends rely on the second: a variant
/// without fields is represented by its number, which must stay below the
/// lowest address an object can have.
pub const MAX_FIELDS: usize = 255;
pub const MAX_VARIANTS: usize = 4096;

pub struct Checked {
    pub program: hir::Program,
    pub diags: Vec<Diagnostic>,
    pub info: Info,
    pub root_file: FileId,
    /// True if the root module declares `main`, usable or not.
    pub has_main: bool,
}

impl Checked {
    pub fn has_errors(&self) -> bool {
        self.diags.iter().any(|d| d.is_error())
    }
}

/// Finds the text of a module of the program: `util/text.tarn` gives the
/// path to show in messages and the contents.
pub type Loader<'a> = &'a dyn Fn(&str) -> Option<(String, String)>;

/// Checks the program whose root module is `text`.
pub fn check(map: &mut SourceMap, path: &str, text: &str, load: Loader) -> Checked {
    let cx = Checker {
        map,
        load,
        diags: Vec::new(),
        modules: Vec::new(),
        by_name: HashMap::new(),
        program: hir::Program::default(),
        sigs: Vec::new(),
        consts: Vec::new(),
        methods: HashMap::new(),
        prelude_types: HashMap::new(),
        prelude_values: HashMap::new(),
        info: Info::default(),
        large_written: Vec::new(),
    };
    cx.run(path, text)
}

/// Checks a program that lives in the file system.
pub fn check_file(map: &mut SourceMap, path: &std::path::Path) -> Result<Checked, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let root = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let load = move |rel: &str| {
        let file = root.join(rel);
        let text = std::fs::read_to_string(&file).ok()?;
        Some((file.display().to_string(), text))
    };
    Ok(check(map, &path.display().to_string(), &text, &load))
}

pub(crate) struct Checker<'a> {
    map: &'a mut SourceMap,
    load: Loader<'a>,
    pub diags: Vec<Diagnostic>,
    pub modules: Vec<Module>,
    by_name: HashMap<String, usize>,
    pub program: hir::Program,
    pub sigs: Vec<Sig>,
    pub consts: Vec<Const>,
    pub methods: HashMap<(Head, String), FnId>,
    prelude_types: HashMap<String, TypeDef>,
    prelude_values: HashMap<String, ValueDef>,
    pub info: Info,
    /// The written types that are too large (SPEC 16), each `Ty::Error`
    /// where it is used.
    pub large_written: Vec<Span>,
}

impl<'a> Checker<'a> {
    fn run(mut self, path: &str, text: &str) -> Checked {
        for name in ["std.prelude", "std.world"] {
            let text = STD
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, t)| *t)
                .unwrap_or("");
            self.add_module(name, &format!("<{name}>"), text, true);
        }
        let stem = std::path::Path::new(path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "main".to_string());
        self.add_module(&stem, path, text, false);
        let root_file = self.modules[ROOT].file;

        // Loading a module may add more modules to the end of the list.
        let mut m = 0;
        while m < self.modules.len() {
            self.load_uses(m);
            m += 1;
        }
        for b in [
            Builtin::Int,
            Builtin::Float,
            Builtin::Bool,
            Builtin::Str,
            Builtin::List,
            Builtin::Never,
        ] {
            self.modules[PRELUDE]
                .types
                .insert(format!("{b:?}"), TypeDef::Builtin(b));
        }
        for m in 0..self.modules.len() {
            self.declare(m);
        }
        self.build_prelude();
        for m in 0..self.modules.len() {
            self.resolve_uses(m);
        }
        for m in 0..self.modules.len() {
            self.resolve_types(m);
        }
        for m in 0..self.modules.len() {
            self.resolve_functions(m);
        }
        self.find_lang_items();
        for c in 0..self.consts.len() {
            self.const_value(c as u32);
        }
        for m in 0..self.modules.len() {
            self.check_bodies(m);
        }
        self.check_instances();
        let has_main = self.modules[ROOT].values.contains_key("main");
        self.describe_declarations();
        self.make_entry();

        let mut diags = self.diags;
        diags.sort_by_key(|d| (d.span.file.0, d.span.lo));
        Checked {
            program: self.program,
            diags,
            info: self.info,
            root_file,
            has_main,
        }
    }

    pub fn err(&mut self, d: Diagnostic) {
        self.diags.push(d);
    }

    /// Fills `info.decls`: one line or a few about every declaration.
    fn describe_declarations(&mut self) {
        let mut decls = Vec::new();
        for module in &self.modules {
            decls.push((
                Span::new(module.file, 0, 0),
                format!("module {}", module.name),
            ));
        }
        for (i, sig) in self.sigs.iter().enumerate() {
            // Tests and lambdas have no name to point at.
            if sig.name.starts_with("test \"") || sig.name.starts_with('<') {
                continue;
            }
            decls.push((sig.span, self.sig_text(FnId(i as u32))));
        }
        for adt in &self.program.adts {
            let params = if adt.type_params.is_empty() {
                String::new()
            } else {
                format!("[{}]", adt.type_params.join(", "))
            };
            let head = format!("{}{params}", adt.name);
            match &adt.kind {
                hir::AdtKind::Struct(fields) => {
                    let mut text = format!("struct {head} {{\n");
                    for f in fields {
                        let line = format!(
                            "{}{}{}: {}",
                            if f.public { "pub " } else { "" },
                            if f.mutable { "var " } else { "" },
                            f.name,
                            f.ty
                        );
                        text.push_str(&format!("  {line}\n"));
                        decls.push((f.span, format!("{line}\n\na field of `{head}`")));
                    }
                    text.push('}');
                    decls.push((adt.span, text));
                }
                hir::AdtKind::Enum(variants) => {
                    let mut text = format!("enum {head} {{\n");
                    for v in variants {
                        let line = if v.fields.is_empty() {
                            v.name.clone()
                        } else {
                            let fields: Vec<String> =
                                v.fields.iter().map(|t| t.to_string()).collect();
                            format!("{}({})", v.name, fields.join(", "))
                        };
                        text.push_str(&format!("  {line}\n"));
                        decls.push((v.span, format!("{line}\n\na variant of `{head}`")));
                    }
                    text.push('}');
                    decls.push((adt.span, text));
                }
            }
        }
        for c in &self.consts {
            let value = match &c.value {
                Some(ConstVal::Int(v)) => format!(": Int = {v}"),
                Some(ConstVal::Float(v)) => format!(": Float = {v:?}"),
                Some(ConstVal::Bool(v)) => format!(": Bool = {v}"),
                Some(ConstVal::Str(v)) => {
                    let text = String::from_utf8_lossy(v);
                    let mut shown: String = text.chars().take(60).collect();
                    if shown.len() < text.len() {
                        shown.push_str("...");
                    }
                    format!(": Str = {shown:?}")
                }
                None => String::new(),
            };
            decls.push((c.span, format!("let {}{value}", c.name)));
        }
        self.info.decls = decls;
    }

    /// Notes that the name at `span` stands for a type.
    pub fn refer_to_type(&mut self, span: Span, def: TypeDef) {
        if let TypeDef::Adt(id) = def {
            let decl = self.adt(id).span;
            self.info.refs.push((span, decl));
        }
    }

    /// Notes that the name at `span` stands for a module.
    pub fn refer_to_module(&mut self, span: Span, target: usize) {
        let file = self.modules[target].file;
        self.info.refs.push((span, Span::new(file, 0, 0)));
    }

    /// Reports `d` unless something was already reported at the same place.
    pub fn err_once(&mut self, d: Diagnostic) {
        if !self.diags.iter().any(|e| e.span == d.span) {
            self.diags.push(d);
        }
    }

    // ---- Pass 1: modules ----

    fn add_module(&mut self, name: &str, path: &str, text: &str, is_std: bool) -> usize {
        let file = self.map.add(path, text);
        let parsed = crate::parser::parse(file, text);
        let broken = parsed.errors.iter().map(|d| d.span).collect();
        self.diags.extend(parsed.errors);
        self.modules.push(Module {
            name: name.to_string(),
            file,
            is_std,
            ast: Rc::new(parsed.module),
            items: Vec::new(),
            broken,
            types: HashMap::new(),
            values: HashMap::new(),
            use_types: HashMap::new(),
            use_values: HashMap::new(),
            use_modules: HashMap::new(),
        });
        self.by_name
            .insert(name.to_string(), self.modules.len() - 1);
        self.modules.len() - 1
    }

    fn load_uses(&mut self, m: usize) {
        let ast = self.modules[m].ast.clone();
        for item in &ast.items {
            let ast::ItemKind::Use(u) = &item.kind else {
                continue;
            };
            let name = u
                .path
                .iter()
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            if name.is_empty() || self.by_name.contains_key(&name) {
                continue;
            }
            let span = u.path[0].span.to(u.path[u.path.len() - 1].span);
            if u.path[0].name == "std" {
                match STD.iter().find(|(n, _)| *n == name) {
                    Some((_, text)) => {
                        self.add_module(&name, &format!("<{name}>"), text, true);
                    }
                    None => {
                        let known: Vec<&str> = STD
                            .iter()
                            .map(|(n, _)| *n)
                            .filter(|n| *n != "std.prelude")
                            .collect();
                        self.err(
                            Diagnostic::error(
                                span,
                                format!("the standard library has no module `{name}`"),
                            )
                            .label("not found")
                            .help(format!("its modules are: {}", known.join(", "))),
                        );
                    }
                }
                continue;
            }
            let rel = format!("{}.tarn", name.replace('.', "/"));
            match (self.load)(&rel) {
                Some((path, text)) => {
                    self.add_module(&name, &path, &text, false);
                }
                None => {
                    self.err(Diagnostic::error(span, format!("cannot find module `{name}`"))
                        .label(format!("there is no file `{rel}`"))
                        .note("modules are looked up from the directory of the program's main file"));
                }
            }
        }
    }

    // ---- Pass 2: declarations ----

    fn declare(&mut self, m: usize) {
        let ast = self.modules[m].ast.clone();
        let mut items = Vec::with_capacity(ast.items.len());
        for (index, item) in ast.items.iter().enumerate() {
            let r = match &item.kind {
                ast::ItemKind::Use(_) => ItemRef::None,
                ast::ItemKind::Struct(s) => {
                    self.declare_adt(m, &s.name, &s.type_params, s.public, true)
                }
                ast::ItemKind::Enum(e) => {
                    self.declare_adt(m, &e.name, &e.type_params, e.public, false)
                }
                ast::ItemKind::Fn(f) => {
                    let id = self.new_function(m, &f.name.name, f.name.span, f.public);
                    if f.owner.is_none() && self.name_is_free(m, &f.name) {
                        self.modules[m]
                            .values
                            .insert(f.name.name.clone(), ValueDef::Fn(id));
                    }
                    ItemRef::Fn(id)
                }
                ast::ItemKind::Const(c) => {
                    let id = self.consts.len() as u32;
                    self.consts.push(Const {
                        module: m,
                        item: index,
                        name: c.name.name.clone(),
                        span: c.name.span,
                        public: c.public,
                        state: 0,
                        value: None,
                    });
                    if self.name_is_free(m, &c.name) {
                        self.modules[m]
                            .values
                            .insert(c.name.name.clone(), ValueDef::Const(id));
                    }
                    ItemRef::Const
                }
                ast::ItemKind::Test(t) => ItemRef::Fn(self.new_function(
                    m,
                    &format!("test \"{}\"", t.name),
                    t.name_span,
                    false,
                )),
            };
            items.push(r);
        }
        self.modules[m].items = items;
    }

    fn def_span(&self, def: ValueDef) -> Span {
        match def {
            ValueDef::Fn(f) => self.program.fns[f.0 as usize].span,
            ValueDef::Const(c) => self.consts[c as usize].span,
        }
    }

    fn name_is_free(&mut self, m: usize, name: &ast::Ident) -> bool {
        if let Some(&old) = self.modules[m].values.get(&name.name) {
            let first = self.def_span(old);
            self.err(
                Diagnostic::error(name.span, format!("`{}` is defined twice", name.name))
                    .label("second definition")
                    .note_at(first, "first defined here"),
            );
            return false;
        }
        true
    }

    fn new_function(&mut self, m: usize, name: &str, span: Span, public: bool) -> FnId {
        self.program.fns.push(hir::Function {
            name: name.to_string(),
            module: m as u32,
            is_std: self.modules[m].is_std,
            public,
            type_params: Vec::new(),
            captures: Vec::new(),
            params: 0,
            param_types: Vec::new(),
            ret: Ty::Unit,
            locals: Vec::new(),
            body: None,
            intrinsic: None,
            span,
        });
        self.sigs.push(Sig {
            name: name.to_string(),
            qual: name.to_string(),
            module: m,
            public,
            owner: None,
            owner_params: 0,
            type_params: Vec::new(),
            params: Vec::new(),
            param_names: Vec::new(),
            ret: Ty::Unit,
            is_method: false,
            span,
        });
        FnId(self.program.fns.len() as u32 - 1)
    }

    fn type_params(&mut self, params: &[ast::Ident], mut seen: Vec<Rc<str>>) -> Vec<Rc<str>> {
        for p in params {
            if seen.iter().any(|s| **s == *p.name) {
                self.err(
                    Diagnostic::error(
                        p.span,
                        format!("type parameter `{}` is listed twice", p.name),
                    )
                    .label("already listed"),
                );
            }
            seen.push(Rc::from(p.name.as_str()));
        }
        seen
    }

    fn declare_adt(
        &mut self,
        m: usize,
        name: &ast::Ident,
        params: &[ast::Ident],
        public: bool,
        is_struct: bool,
    ) -> ItemRef {
        let type_params = self.type_params(params, Vec::new());
        let id = AdtId(self.program.adts.len() as u32);
        self.program.adts.push(hir::Adt {
            name: name.name.clone(),
            module: m as u32,
            public,
            type_params,
            kind: if is_struct {
                hir::AdtKind::Struct(Vec::new())
            } else {
                hir::AdtKind::Enum(Vec::new())
            },
            span: name.span,
        });
        if let Some(&old) = self.modules[m].types.get(&name.name) {
            let mut d =
                Diagnostic::error(name.span, format!("type `{}` is defined twice", name.name))
                    .label("second definition");
            if let TypeDef::Adt(old) = old {
                d = d.note_at(self.program.adts[old.0 as usize].span, "first defined here");
            }
            self.err(d);
        } else {
            self.modules[m]
                .types
                .insert(name.name.clone(), TypeDef::Adt(id));
        }
        ItemRef::Adt(id)
    }

    fn build_prelude(&mut self) {
        for (name, def) in &self.modules[PRELUDE].types {
            let public = match def {
                TypeDef::Adt(id) => self.program.adts[id.0 as usize].public,
                TypeDef::Builtin(_) => true,
            };
            if public {
                self.prelude_types.insert(name.clone(), *def);
            }
        }
        for (name, def) in &self.modules[WORLD].types {
            if let TypeDef::Adt(id) = def
                && self.program.adts[id.0 as usize].public
            {
                self.prelude_types.insert(name.clone(), *def);
            }
        }
        for (name, def) in &self.modules[PRELUDE].values {
            if let ValueDef::Fn(f) = def
                && self.program.fns[f.0 as usize].public
            {
                self.prelude_values.insert(name.clone(), *def);
            }
        }
    }

    // ---- Pass 3: imports ----

    /// True if code in module `from` may use an item of module `owner`.
    pub fn visible(&self, from: usize, owner: usize, public: bool) -> bool {
        public || from == owner || (self.modules[from].is_std && self.modules[owner].is_std)
    }

    fn resolve_uses(&mut self, m: usize) {
        let ast = self.modules[m].ast.clone();
        for item in &ast.items {
            let ast::ItemKind::Use(u) = &item.kind else {
                continue;
            };
            let name = u
                .path
                .iter()
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            let Some(&target) = self.by_name.get(&name) else {
                continue;
            };
            let Some(last) = u.path.last() else { continue };
            self.modules[m]
                .use_modules
                .insert(last.name.clone(), target);
            self.refer_to_module(last.span, target);
            for n in u.names.iter().flatten() {
                if n.is_upper() {
                    match self.modules[target].types.get(&n.name).copied() {
                        Some(def) => {
                            if let TypeDef::Adt(id) = def {
                                let adt = &self.program.adts[id.0 as usize];
                                let (public, span) = (adt.public, adt.span);
                                self.info.refs.push((n.span, span));
                                if !self.visible(m, target, public) {
                                    self.private(n.span, &n.name, target, span);
                                    continue;
                                }
                            }
                            self.modules[m].use_types.insert(n.name.clone(), def);
                        }
                        None => {
                            let mut d = Diagnostic::error(
                                n.span,
                                format!("module `{name}` has no type `{}`", n.name),
                            )
                            .label("not found");
                            // The variants are not resolved yet: look in the syntax.
                            let owner =
                                self.modules[target]
                                    .ast
                                    .items
                                    .iter()
                                    .find_map(|i| match &i.kind {
                                        ast::ItemKind::Enum(e)
                                            if e.variants.iter().any(|v| v.name.name == n.name) =>
                                        {
                                            Some(e.name.name.clone())
                                        }
                                        _ => None,
                                    });
                            if let Some(owner) = owner {
                                d = d.help(format!("`{}` is a variant of `{owner}`; import `{owner}` and its variants come with it", n.name));
                            } else if let Some(s) =
                                suggest(&n.name, self.modules[target].types.keys())
                            {
                                d = d.help(format!("did you mean `{s}`?"));
                            }
                            self.err(d);
                        }
                    }
                } else {
                    match self.modules[target].values.get(&n.name).copied() {
                        Some(def) => {
                            let public = match def {
                                ValueDef::Fn(f) => self.program.fns[f.0 as usize].public,
                                ValueDef::Const(c) => self.consts[c as usize].public,
                            };
                            let span = self.def_span(def);
                            self.info.refs.push((n.span, span));
                            if !self.visible(m, target, public) {
                                self.private(n.span, &n.name, target, span);
                                continue;
                            }
                            self.modules[m].use_values.insert(n.name.clone(), def);
                        }
                        None => {
                            let mut d = Diagnostic::error(
                                n.span,
                                format!("module `{name}` has no item `{}`", n.name),
                            )
                            .label("not found");
                            if let Some(s) = suggest(&n.name, self.modules[target].values.keys()) {
                                d = d.help(format!("did you mean `{s}`?"));
                            }
                            self.err(d);
                        }
                    }
                }
            }
        }
    }

    pub fn private(&mut self, at: Span, name: &str, owner: usize, def: Span) {
        let module = self.modules[owner].name.clone();
        let mut d = Diagnostic::error(at, format!("`{name}` is private to module `{module}`"))
            .label("not visible here");
        if self.modules[owner].is_std {
            d = d.note("it is an internal part of the standard library");
        } else {
            d = d
                .note_at(def, "defined here without `pub`")
                .help("mark it `pub` to use it from other modules");
        }
        self.err(d);
    }

    // ---- Names ----

    pub fn lookup_type(&self, m: usize, name: &str) -> Option<TypeDef> {
        let module = &self.modules[m];
        module
            .types
            .get(name)
            .or_else(|| module.use_types.get(name))
            .or_else(|| self.prelude_types.get(name))
            .copied()
    }

    pub fn lookup_value(&self, m: usize, name: &str) -> Option<ValueDef> {
        let module = &self.modules[m];
        module
            .values
            .get(name)
            .or_else(|| module.use_values.get(name))
            .or_else(|| self.prelude_values.get(name))
            .copied()
    }

    /// The names of the types visible in a module, for suggestions.
    pub fn type_names(&self, m: usize) -> Vec<String> {
        let module = &self.modules[m];
        module
            .types
            .keys()
            .chain(module.use_types.keys())
            .chain(self.prelude_types.keys())
            .cloned()
            .collect()
    }

    pub fn value_names(&self, m: usize) -> Vec<String> {
        let module = &self.modules[m];
        module
            .values
            .keys()
            .chain(module.use_values.keys())
            .chain(self.prelude_values.keys())
            .cloned()
            .collect()
    }

    /// The enums in scope that have a variant with this name (SPEC 3.3).
    pub fn variant_candidates(&self, m: usize, name: &str) -> Vec<(AdtId, u32)> {
        let module = &self.modules[m];
        let mut found: Vec<(AdtId, u32)> = Vec::new();
        for def in module
            .types
            .values()
            .chain(module.use_types.values())
            .chain(self.prelude_types.values())
        {
            if let TypeDef::Adt(id) = def
                && let Some(v) = self.variant_index(*id, name)
                && !found.contains(&(*id, v))
            {
                // A local type hides a prelude type of the same name.
                let adt_name = &self.program.adts[id.0 as usize].name;
                if self.lookup_type(m, adt_name) == Some(*def) {
                    found.push((*id, v));
                }
            }
        }
        found.sort();
        found
    }

    pub fn variant_index(&self, adt: AdtId, name: &str) -> Option<u32> {
        self.program.adts[adt.0 as usize]
            .variants()
            .iter()
            .position(|v| v.name == name)
            .map(|i| i as u32)
    }

    pub fn adt(&self, id: AdtId) -> &hir::Adt {
        &self.program.adts[id.0 as usize]
    }

    pub fn adt_ty(&self, id: AdtId, args: Vec<Ty>) -> Ty {
        Ty::Adt(id, Rc::from(self.adt(id).name.as_str()), args)
    }

    pub fn is_struct(&self, id: AdtId) -> bool {
        matches!(self.adt(id).kind, hir::AdtKind::Struct(_))
    }

    pub fn option(&self) -> AdtId {
        self.program.lang.option.unwrap_or(AdtId(0))
    }

    pub fn result(&self) -> AdtId {
        self.program.lang.result.unwrap_or(AdtId(0))
    }

    pub fn option_ty(&self, inner: Ty) -> Ty {
        self.adt_ty(self.option(), vec![inner])
    }

    pub fn head_of(&self, ty: &Ty) -> Option<Head> {
        Some(match ty {
            Ty::Int => Head::Int,
            Ty::Float => Head::Float,
            Ty::Bool => Head::Bool,
            Ty::Str => Head::Str,
            Ty::List(_) => Head::List,
            Ty::Adt(id, _, _) => Head::Adt(*id),
            _ => return None,
        })
    }

    pub fn head_name(&self, head: Head) -> String {
        match head {
            Head::Adt(id) => self.adt(id).name.clone(),
            other => format!("{other:?}"),
        }
    }

    pub fn method_names(&self, head: Head) -> Vec<String> {
        self.methods
            .keys()
            .filter(|(h, _)| *h == head)
            .map(|(_, n)| n.clone())
            .collect()
    }

    /// A function of the standard library that the compiler calls itself.
    pub fn std_fn(&self, module: usize, name: &str) -> Option<FnId> {
        match self.modules[module].values.get(name) {
            Some(ValueDef::Fn(f)) => Some(*f),
            _ => None,
        }
    }

    pub fn prelude_fn(&self, name: &str) -> Option<FnId> {
        self.std_fn(PRELUDE, name)
    }

    /// A function's signature as it is written.
    pub fn sig_text(&self, f: FnId) -> String {
        let sig = &self.sigs[f.0 as usize];
        let own = &sig.type_params[sig.owner_params.min(sig.type_params.len())..];
        let generics = if own.is_empty() {
            String::new()
        } else {
            format!("[{}]", own.join(", "))
        };
        let params: Vec<String> = sig
            .params
            .iter()
            .zip(&sig.param_names)
            .enumerate()
            .map(|(i, (t, n))| {
                if i == 0 && sig.is_method {
                    "self".to_string()
                } else {
                    format!("{n}: {t}")
                }
            })
            .collect();
        let ret = if sig.ret == Ty::Unit {
            String::new()
        } else {
            format!(" -> {}", sig.ret)
        };
        format!("fn {}{generics}({}){ret}", sig.qual, params.join(", "))
    }

    // ---- Pass 4: signatures ----

    /// Turns a written type into a type. `params` are the type parameters
    /// in scope. A type of too many parts (SPEC 16) is an error here.
    pub fn resolve_type(&mut self, m: usize, t: &ast::TypeExpr, params: &[Rc<str>]) -> Ty {
        let ty = self.written_type(m, t, params);
        self.fit_written(ty, t.span)
    }

    fn written_type(&mut self, m: usize, t: &ast::TypeExpr, params: &[Rc<str>]) -> Ty {
        match &t.kind {
            ast::TypeKind::Error => Ty::Error,
            ast::TypeKind::Tuple(items) if items.is_empty() => Ty::Unit,
            ast::TypeKind::Tuple(items) => Ty::Tuple(
                items
                    .iter()
                    .map(|i| self.written_type(m, i, params))
                    .collect(),
            ),
            ast::TypeKind::Fn { params: ps, ret } => {
                let ps = ps.iter().map(|p| self.written_type(m, p, params)).collect();
                let ret = ret
                    .as_ref()
                    .map(|r| self.written_type(m, r, params))
                    .unwrap_or(Ty::Unit);
                Ty::Fn(ps, Box::new(ret))
            }
            ast::TypeKind::Option(inner) => {
                let inner = self.written_type(m, inner, params);
                self.option_ty(inner)
            }
            ast::TypeKind::Named { path, name, args } => {
                let args_ty: Vec<Ty> = args
                    .iter()
                    .map(|a| self.written_type(m, a, params))
                    .collect();
                let def = if path.is_empty() {
                    if let Some(i) = params.iter().position(|p| **p == *name.name) {
                        if !args.is_empty() {
                            self.err(
                                Diagnostic::error(
                                    t.span,
                                    format!(
                                        "type parameter `{}` takes no type arguments",
                                        name.name
                                    ),
                                )
                                .label("remove the brackets"),
                            );
                        }
                        return Ty::Param(i as u32, params[i].clone());
                    }
                    match self.lookup_type(m, &name.name) {
                        Some(def) => def,
                        None => {
                            self.unknown_type(m, name);
                            return Ty::Error;
                        }
                    }
                } else {
                    let Some(target) = self.module_path(m, path) else {
                        return Ty::Error;
                    };
                    match self.modules[target].types.get(&name.name).copied() {
                        Some(def) => {
                            if let TypeDef::Adt(id) = def {
                                let (public, span) = (self.adt(id).public, self.adt(id).span);
                                if !self.visible(m, target, public) {
                                    self.private(name.span, &name.name, target, span);
                                }
                            }
                            def
                        }
                        None => {
                            let module = self.modules[target].name.clone();
                            let mut d = Diagnostic::error(
                                name.span,
                                format!("module `{module}` has no type `{}`", name.name),
                            )
                            .label("not found");
                            if let Some(s) = suggest(&name.name, self.modules[target].types.keys())
                            {
                                d = d.help(format!("did you mean `{s}`?"));
                            }
                            self.err(d);
                            return Ty::Error;
                        }
                    }
                };
                self.refer_to_type(name.span, def);
                self.apply_type(def, args_ty, name)
            }
        }
    }

    /// The module named by `a.b` in a qualified name.
    pub fn module_path(&mut self, m: usize, path: &[ast::Ident]) -> Option<usize> {
        let last = path.last()?;
        if let Some(&target) = self.modules[m].use_modules.get(&last.name) {
            self.refer_to_module(last.span, target);
            return Some(target);
        }
        let mut d = Diagnostic::error(last.span, format!("cannot find module `{}`", last.name))
            .label("not imported");
        if self.by_name.contains_key(&last.name) || path.len() == 1 {
            d = d.help(format!("add `use {}` at the top of the file", last.name));
        }
        self.err(d);
        None
    }

    pub fn type_arity(&self, def: TypeDef) -> usize {
        match def {
            TypeDef::Builtin(Builtin::List) => 1,
            TypeDef::Builtin(_) => 0,
            TypeDef::Adt(id) => self.adt(id).type_params.len(),
        }
    }

    pub fn apply_type(&mut self, def: TypeDef, args: Vec<Ty>, name: &ast::Ident) -> Ty {
        let want = self.type_arity(def);
        if args.len() != want {
            let shape = match def {
                TypeDef::Adt(id) if want > 0 => {
                    format!("{}[{}]", name.name, self.adt(id).type_params.join(", "))
                }
                TypeDef::Builtin(Builtin::List) => "List[T]".to_string(),
                _ => name.name.clone(),
            };
            let msg = match (want, args.len()) {
                (0, _) => format!("`{}` takes no type arguments", name.name),
                (1, 0) => format!("`{}` needs a type argument", name.name),
                (_, 0) => format!("`{}` needs {want} type arguments", name.name),
                (_, n) => format!(
                    "`{}` takes {want} type argument{}, but {n} {} given",
                    name.name,
                    plural(want),
                    if n == 1 { "was" } else { "were" }
                ),
            };
            self.err(Diagnostic::error(name.span, msg).label(format!("written `{shape}`")));
            return Ty::Error;
        }
        match def {
            TypeDef::Builtin(Builtin::Int) => Ty::Int,
            TypeDef::Builtin(Builtin::Float) => Ty::Float,
            TypeDef::Builtin(Builtin::Bool) => Ty::Bool,
            TypeDef::Builtin(Builtin::Str) => Ty::Str,
            TypeDef::Builtin(Builtin::Never) => Ty::Never,
            TypeDef::Builtin(Builtin::List) => {
                Ty::List(Box::new(args.into_iter().next().unwrap_or(Ty::Error)))
            }
            TypeDef::Adt(id) => self.adt_ty(id, args),
        }
    }

    fn unknown_type(&mut self, m: usize, name: &ast::Ident) {
        let mut d = Diagnostic::error(name.span, format!("cannot find type `{}`", name.name));
        let known = match name.name.as_str() {
            "String" | "Text" | "Char" => {
                Some(("Str", "text is `Str`; a character is an `Int` code point"))
            }
            "Integer" | "Int64" | "I64" | "Long" | "I32" | "Int32" | "U8" | "U32" | "U64"
            | "Usize" | "Byte" => {
                Some(("Int", "Tarn has one integer type, `Int` (64 bits, signed)"))
            }
            "Double" | "F64" | "F32" | "Number" | "Real" => Some((
                "Float",
                "Tarn has one floating-point type, `Float` (64 bits)",
            )),
            "Boolean" => Some(("Bool", "the boolean type is `Bool`")),
            "Vec" | "Array" | "ArrayList" | "Vector" | "Slice" => {
                Some(("List", "the growable sequence type is `List[T]`"))
            }
            "HashMap" | "Dict" | "Dictionary" | "Table" | "Hash" => {
                Some(("Map", "the map type is `Map[K, V]`"))
            }
            "Void" | "Unit" | "Nil" | "None" => Some((
                "()",
                "a function that returns nothing has no `->`; the unit type is `()`",
            )),
            "Maybe" | "Optional" => Some(("T?", "an optional value has type `T?`")),
            _ => None,
        };
        if let Some((short, long)) = known {
            d = d.label(format!("did you mean `{short}`?")).help(long);
        } else if let Some(s) = suggest(&name.name, self.type_names(m).iter()) {
            d = d.label("not found").help(format!("did you mean `{s}`?"));
        } else if name.name.len() == 1 {
            d = d.label("not found").help(format!("a type parameter is declared in brackets after the name: `fn name[{0}](...)` or `struct Name[{0}]`", name.name));
        } else {
            d = d.label("not found");
        }
        self.err(d);
    }

    fn resolve_types(&mut self, m: usize) {
        let ast = self.modules[m].ast.clone();
        for (index, item) in ast.items.iter().enumerate() {
            let ItemRef::Adt(id) = self.modules[m].items[index] else {
                continue;
            };
            let params = self.adt(id).type_params.clone();
            match &item.kind {
                ast::ItemKind::Struct(s) => {
                    let mut fields: Vec<hir::Field> = Vec::new();
                    for f in &s.fields {
                        let ty = self.resolve_type(m, &f.ty, &params);
                        if let Some(old) = fields.iter().find(|o| o.name == f.name.name) {
                            let first = old.span;
                            self.err(
                                Diagnostic::error(
                                    f.name.span,
                                    format!("field `{}` is declared twice", f.name.name),
                                )
                                .label("second declaration")
                                .note_at(first, "first declared here"),
                            );
                            continue;
                        }
                        if fields.len() == MAX_FIELDS {
                            self.err(
                                Diagnostic::error(
                                    f.name.span,
                                    format!("a struct can have at most {MAX_FIELDS} fields"),
                                )
                                .label(format!("field {} starts here", MAX_FIELDS + 1))
                                .help("group related fields into a struct of their own"),
                            );
                            break;
                        }
                        fields.push(hir::Field {
                            name: f.name.name.clone(),
                            ty,
                            mutable: f.mutable,
                            public: f.public,
                            span: f.name.span,
                        });
                    }
                    self.program.adts[id.0 as usize].kind = hir::AdtKind::Struct(fields);
                }
                ast::ItemKind::Enum(e) => {
                    let mut variants: Vec<hir::Variant> = Vec::new();
                    for v in &e.variants {
                        let fields = v
                            .fields
                            .iter()
                            .map(|f| self.resolve_type(m, &f.ty, &params))
                            .collect();
                        if let Some(old) = variants.iter().find(|o| o.name == v.name.name) {
                            let first = old.span;
                            self.err(
                                Diagnostic::error(
                                    v.name.span,
                                    format!("variant `{}` is declared twice", v.name.name),
                                )
                                .label("second declaration")
                                .note_at(first, "first declared here"),
                            );
                            continue;
                        }
                        if variants.len() == MAX_VARIANTS {
                            self.err(
                                Diagnostic::error(
                                    v.name.span,
                                    format!("an enum can have at most {MAX_VARIANTS} variants"),
                                )
                                .label(format!("variant {} starts here", MAX_VARIANTS + 1)),
                            );
                            break;
                        }
                        if v.fields.len() > MAX_FIELDS {
                            self.err(
                                Diagnostic::error(
                                    v.name.span,
                                    format!("a variant can have at most {MAX_FIELDS} fields"),
                                )
                                .label(format!("this one has {}", v.fields.len()))
                                .help("give the variant one field that is a struct"),
                            );
                            continue;
                        }
                        variants.push(hir::Variant {
                            name: v.name.name.clone(),
                            fields,
                            span: v.name.span,
                        });
                    }
                    self.program.adts[id.0 as usize].kind = hir::AdtKind::Enum(variants);
                }
                _ => {}
            }
        }
    }

    fn resolve_functions(&mut self, m: usize) {
        let ast = self.modules[m].ast.clone();
        for (index, item) in ast.items.iter().enumerate() {
            let (ast::ItemKind::Fn(f), ItemRef::Fn(id)) =
                (&item.kind, self.modules[m].items[index])
            else {
                continue;
            };
            self.resolve_fn(m, f, id);
        }
    }

    fn resolve_fn(&mut self, m: usize, f: &ast::FnDecl, id: FnId) {
        let mut owner = None;
        let mut owner_ty = Ty::Error;
        let mut owner_params = Vec::new();
        if let Some(o) = &f.owner {
            match self.lookup_type(m, &o.name.name) {
                None => self.unknown_type(m, &o.name),
                Some(def) => {
                    self.refer_to_type(o.name.span, def);
                    if self.modules[m].types.get(&o.name.name) != Some(&def) {
                        let what = match def {
                            TypeDef::Adt(id) => format!(
                                "module `{}`",
                                self.modules[self.adt(id).module as usize].name
                            ),
                            TypeDef::Builtin(_) => "the standard library".to_string(),
                        };
                        let shown = if o.type_params.is_empty() {
                            o.name.name.clone()
                        } else {
                            format!(
                                "{}[{}]",
                                o.name.name,
                                o.type_params
                                    .iter()
                                    .map(|t| t.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        };
                        self.err(Diagnostic::error(o.name.span, format!("methods of `{}` can be declared only in {what}", o.name.name))
                            .label("this type is declared elsewhere")
                            .help(format!("write a plain function that takes the value instead: `fn {}(value: {shown}, ...)`", f.name.name)));
                        // Its type parameters still count as declared.
                        owner_params = self.type_params(&o.type_params, Vec::new());
                    } else if self.type_arity(def) != o.type_params.len() {
                        let want = self.type_arity(def);
                        let shape = match def {
                            TypeDef::Adt(id) if want > 0 => {
                                format!("{}[{}]", o.name.name, self.adt(id).type_params.join(", "))
                            }
                            TypeDef::Builtin(Builtin::List) => "List[T]".to_string(),
                            _ => o.name.name.clone(),
                        };
                        self.err(
                            Diagnostic::error(
                                o.name.span,
                                format!(
                                    "`{}` has {want} type parameter{}; list {} before the dot",
                                    o.name.name,
                                    plural(want),
                                    if want == 1 { "it" } else { "them" }
                                ),
                            )
                            .label(format!("write `fn {shape}.{}`", f.name.name)),
                        );
                    } else {
                        owner_params = self.type_params(&o.type_params, Vec::new());
                        let args: Vec<Ty> = owner_params
                            .iter()
                            .enumerate()
                            .map(|(i, n)| Ty::Param(i as u32, n.clone()))
                            .collect();
                        owner_ty = self.apply_type(def, args, &o.name);
                        owner = self.head_of(&owner_ty);
                    }
                }
            }
        }
        let type_params = self.type_params(&f.type_params, owner_params.clone());
        let mut params = Vec::new();
        let mut names: Vec<String> = Vec::new();
        let mut is_method = false;
        for (i, p) in f.params.iter().enumerate() {
            if names.contains(&p.name.name) {
                self.err(
                    Diagnostic::error(
                        p.name.span,
                        format!("parameter `{}` is listed twice", p.name.name),
                    )
                    .label("already a parameter"),
                );
            }
            names.push(p.name.name.clone());
            let ty = match &p.ty {
                Some(t) => self.resolve_type(m, t, &type_params),
                None if p.name.name == "self" && i == 0 => {
                    if f.owner.is_some() {
                        is_method = true;
                        owner_ty.clone()
                    } else {
                        // The parser has usually said so already.
                        self.err_once(
                            Diagnostic::error(p.name.span, "`self` is only available in methods")
                                .label("this function belongs to no type")
                                .help("declare a method as `fn Type.name(self)`"),
                        );
                        Ty::Error
                    }
                }
                None if p.name.name == "self" => {
                    self.err_once(
                        Diagnostic::error(p.name.span, "`self` must be the first parameter")
                            .label("move it to the front"),
                    );
                    Ty::Error
                }
                None => {
                    self.err_once(
                        Diagnostic::error(
                            p.name.span,
                            format!("parameter `{}` needs a type", p.name.name),
                        )
                        .label("no type given")
                        .help(format!("write `{}: Type`", p.name.name)),
                    );
                    Ty::Error
                }
            };
            if params.len() == MAX_FIELDS {
                self.err_once(
                    Diagnostic::error(
                        p.name.span,
                        format!("a function can have at most {MAX_FIELDS} parameters"),
                    )
                    .label(format!("parameter {} starts here", MAX_FIELDS + 1))
                    .help("pass a struct or a list instead"),
                );
            }
            params.push(ty);
        }
        let ret = f
            .ret
            .as_ref()
            .map(|r| self.resolve_type(m, r, &type_params))
            .unwrap_or(Ty::Unit);

        let qual = match &f.owner {
            Some(o) => format!("{}.{}", o.name.name, f.name.name),
            None => f.name.name.clone(),
        };
        if let Some(head) = owner {
            if let Some(&old) = self.methods.get(&(head, f.name.name.clone())) {
                let first = self.program.fns[old.0 as usize].span;
                self.err(
                    Diagnostic::error(f.name.span, format!("`{qual}` is defined twice"))
                        .label("second definition")
                        .note_at(first, "first defined here"),
                );
            } else {
                if let Head::Adt(adt) = head
                    && let Some(field) = self
                        .adt(adt)
                        .fields()
                        .iter()
                        .find(|fd| fd.name == f.name.name)
                {
                    let first = field.span;
                    self.err(
                        Diagnostic::error(
                            f.name.span,
                            format!("`{qual}` has the same name as a field"),
                        )
                        .label("a method may not share a name with a field")
                        .note_at(first, "the field is declared here"),
                    );
                }
                self.methods.insert((head, f.name.name.clone()), id);
            }
        }
        let func = &mut self.program.fns[id.0 as usize];
        func.name = qual.clone();
        func.type_params = type_params.clone();
        func.params = params.len() as u32;
        func.param_types = params.clone();
        func.ret = ret.clone();
        let sig = &mut self.sigs[id.0 as usize];
        sig.qual = qual;
        sig.owner = owner;
        sig.owner_params = owner_params.len();
        sig.type_params = type_params;
        sig.params = params;
        sig.param_names = names;
        sig.ret = ret;
        sig.is_method = is_method;
    }

    fn find_lang_items(&mut self) {
        let adt = |cx: &Checker, name: &str| match cx.modules[PRELUDE].types.get(name) {
            Some(TypeDef::Adt(id)) => Some(*id),
            _ => None,
        };
        let option = adt(self, "Option");
        let result = adt(self, "Result");
        let map = adt(self, "Map");
        let method = |cx: &Checker, name: &str| {
            map.and_then(|id| cx.methods.get(&(Head::Adt(id), name.to_string())).copied())
        };
        let lang = hir::Lang {
            option,
            result,
            map,
            map_eq: method(self, "equals"),
            map_text: method(self, "text"),
            map_hash: method(self, "hash_code"),
            real_world: self.std_fn(WORLD, "real_world"),
        };
        self.program.lang = lang;
    }

    // ---- Pass 6: bodies ----

    fn check_bodies(&mut self, m: usize) {
        let ast = self.modules[m].ast.clone();
        for (index, item) in ast.items.iter().enumerate() {
            let ItemRef::Fn(id) = self.modules[m].items[index] else {
                continue;
            };
            let broken = self.modules[m]
                .broken
                .iter()
                .any(|b| item.span.lo <= b.lo && b.lo <= item.span.hi);
            match &item.kind {
                ast::ItemKind::Fn(f) => match &f.body {
                    Some(_) if broken => {}
                    Some(body) => body::check_function(self, m, id, f, body),
                    None => {
                        let qual = self.sigs[id.0 as usize].qual.clone();
                        let intrinsic = if self.modules[m].is_std {
                            Intrinsic::by_name(&qual)
                        } else {
                            None
                        };
                        if intrinsic.is_none() && !broken {
                            self.err(
                                Diagnostic::error(
                                    f.name.span,
                                    format!("function `{qual}` has no body"),
                                )
                                .label("a body is `{ ... }` or `=> expression`"),
                            );
                        }
                        self.program.fns[id.0 as usize].intrinsic = intrinsic;
                    }
                },
                ast::ItemKind::Test(t) => {
                    if !broken {
                        body::check_test(self, m, id, t);
                    }
                    if m == ROOT {
                        self.program.tests.push(hir::Test {
                            name: t.name.clone(),
                            func: id,
                            span: t.name_span,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    // ---- The entry point ----

    /// Builds the function that runs `main` and returns the exit status.
    fn make_entry(&mut self) {
        let Some(ValueDef::Fn(main)) = self.modules[ROOT].values.get("main").copied() else {
            return;
        };
        let sig = &self.sigs[main.0 as usize];
        let span = sig.span;
        let world = match self.modules[WORLD].types.get("World") {
            Some(TypeDef::Adt(id)) => self.adt_ty(*id, Vec::new()),
            _ => Ty::Error,
        };
        let mut ok = true;
        if !sig.type_params.is_empty() {
            self.err(
                Diagnostic::error(span, "`main` cannot have type parameters")
                    .label("remove the type parameters"),
            );
            ok = false;
        }
        let sig = &self.sigs[main.0 as usize];
        let takes_world = match sig.params.as_slice() {
            [] => false,
            [p] if *p == world || p.is_error() => true,
            _ => {
                self.err(
                    Diagnostic::error(span, "`main` takes no parameters, or one `World`")
                        .label("written `fn main()` or `fn main(w: World)`"),
                );
                ok = false;
                false
            }
        };
        let sig = &self.sigs[main.0 as usize];
        let ret = sig.ret.clone();
        let error_ty = match &ret {
            Ty::Unit | Ty::Int | Ty::Error => None,
            Ty::Adt(id, _, args)
                if Some(*id) == self.program.lang.result && args[0] == Ty::Unit =>
            {
                Some(args[1].clone())
            }
            other => {
                let d = Diagnostic::error(span, format!("`main` cannot return `{other}`"))
                    .label("returns `()`, `Int` or `Result[(), E]`")
                    .note("an `Int` is the exit status; `Err(e)` prints the error and exits with status 1");
                self.err(d);
                ok = false;
                None
            }
        };
        let (Some(real_world), Some(exit_code)) = (
            self.program.lang.real_world,
            self.std_fn(WORLD, "exit_code"),
        ) else {
            return;
        };
        if !ok || self.diags.iter().any(|d| d.is_error()) {
            return;
        }
        let call = |func: FnId, targs: Vec<Ty>, args: Vec<hir::Expr>, ty: Ty| hir::Expr {
            kind: hir::ExprKind::Call { func, targs, args },
            ty,
            span,
        };
        let args = if takes_world {
            vec![call(real_world, Vec::new(), Vec::new(), world)]
        } else {
            Vec::new()
        };
        let run = call(main, Vec::new(), args, ret.clone());
        let body = match error_ty {
            Some(e) => call(exit_code, vec![e], vec![run], Ty::Int),
            None if ret == Ty::Int => run,
            None => hir::Expr {
                kind: hir::ExprKind::Block(
                    vec![hir::Stmt::Expr(run)],
                    Some(Box::new(hir::Expr {
                        kind: hir::ExprKind::Int(0),
                        ty: Ty::Int,
                        span,
                    })),
                ),
                ty: Ty::Int,
                span,
            },
        };
        self.program.fns.push(hir::Function {
            name: "<entry>".to_string(),
            module: ROOT as u32,
            is_std: false,
            public: false,
            type_params: Vec::new(),
            captures: Vec::new(),
            params: 0,
            param_types: Vec::new(),
            ret: Ty::Int,
            locals: Vec::new(),
            body: Some(body),
            intrinsic: None,
            span,
        });
        self.program.entry = Some(FnId(self.program.fns.len() as u32 - 1));
    }
}

pub fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The candidate closest to `name`, if one is close enough to be a typo.
pub fn suggest<'s, S: AsRef<str> + 's>(
    name: &str,
    candidates: impl Iterator<Item = &'s S>,
) -> Option<String> {
    let limit = match name.len() {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    };
    let mut best: Option<(usize, String)> = None;
    for c in candidates {
        let c = c.as_ref();
        if c == name {
            continue;
        }
        let d = if c.eq_ignore_ascii_case(name) {
            0
        } else {
            distance(name, c)
        };
        if d <= limit
            && best
                .as_ref()
                .is_none_or(|(bd, bc)| d < *bd || (d == *bd && c < bc.as_str()))
        {
            best = Some((d, c.to_string()));
        }
    }
    best.map(|(_, c)| c)
}

/// Edit distance, counting a swap of two neighbours as one edit.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = d;
        }
    }
    rows[a.len()][b.len()]
}
