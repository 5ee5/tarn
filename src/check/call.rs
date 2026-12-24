//! Names, calls, construction and field access.

use super::body::{Body, Why};
use super::large::{FULL, clip};
use super::{Head, TypeDef, ValueDef, plural, suggest};
use crate::ast::{self, ExprKind};
use crate::diag::Diagnostic;
use crate::hir::{self, FnId};
use crate::source::Span;
use crate::types::{AdtId, Ty};

/// What stands before a dot when it is not a value.
pub(super) enum Ns<'e> {
    Module(usize),
    Type(TypeDef, &'e [ast::TypeExpr], Span),
}

pub(super) enum VariantLookup {
    Found(AdtId, u32),
    Ambiguous(Vec<(AdtId, u32)>),
    NotFound,
}

impl Body<'_, '_> {
    // ---- Names ----

    /// A lower-case name that is not a local: an item of this module, an
    /// imported item or a prelude function. `Err` is a module of that name.
    pub fn value_def(&self, name: &str) -> Result<Option<ValueDef>, usize> {
        let module = &self.cx.modules[self.m];
        if let Some(def) = module
            .values
            .get(name)
            .or_else(|| module.use_values.get(name))
        {
            return Ok(Some(*def));
        }
        if let Some(target) = module.use_modules.get(name) {
            return Err(*target);
        }
        Ok(self.cx.lookup_value(self.m, name))
    }

    pub fn name(&mut self, name: &str, span: Span) -> hir::Expr {
        if let Some(id) = self.lookup(name, span) {
            return self.local_expr(id, span);
        }
        match self.value_def(name) {
            Ok(Some(ValueDef::Fn(f))) => self.fn_ref(f, span),
            Ok(Some(ValueDef::Const(c))) => self.const_expr(c, span),
            Ok(None) => {
                self.unknown_name(name, span);
                self.error_expr(span)
            }
            Err(target) => {
                let module = self.cx.modules[target].name.clone();
                self.cx.err(Diagnostic::error(span, format!("`{name}` is a module, not a value"))
                    .label("a module cannot be used as a value")
                    .help(format!("use one of its items: `{name}.item`, where `item` is declared `pub` in module `{module}`")));
                self.error_expr(span)
            }
        }
    }

    fn const_expr(&mut self, c: u32, span: Span) -> hir::Expr {
        let decl = self.cx.consts[c as usize].span;
        self.cx.info.refs.push((span, decl));
        match self.cx.const_value(c) {
            Some(super::ConstVal::Int(v)) => self.mk(hir::ExprKind::Int(v), Ty::Int, span),
            Some(super::ConstVal::Float(v)) => self.mk(hir::ExprKind::Float(v), Ty::Float, span),
            Some(super::ConstVal::Bool(v)) => self.mk(hir::ExprKind::Bool(v), Ty::Bool, span),
            Some(super::ConstVal::Str(v)) => self.mk(hir::ExprKind::Str(v), Ty::Str, span),
            None => self.error_expr(span),
        }
    }

    /// A named function used as a value.
    fn fn_ref(&mut self, f: FnId, span: Span) -> hir::Expr {
        let sig = &self.cx.sigs[f.0 as usize];
        let (module, public, decl, name) = (sig.module, sig.public, sig.span, sig.name.clone());
        let n = sig.type_params.len();
        self.cx.info.refs.push((span, decl));
        self.cx.info.hovers.push((span, self.cx.sig_text(f)));
        if !self.cx.visible(self.m, module, public) {
            self.cx.private(span, &name, module, decl);
        }
        let targs: Vec<Ty> = (0..n).map(|_| self.inf.fresh()).collect();
        let sig = &self.cx.sigs[f.0 as usize];
        let ty = Ty::Fn(
            sig.params.iter().map(|p| p.subst(&targs)).collect(),
            Box::new(sig.ret.subst(&targs)),
        );
        self.mk(hir::ExprKind::FnRef { func: f, targs }, ty, span)
    }

    pub fn unknown_name(&mut self, name: &str, span: Span) {
        let mut d = Diagnostic::error(span, format!("cannot find `{name}`"));
        let known = match name {
            "null" | "nil" | "none" | "undefined" => Some((
                "not a Tarn value",
                "Tarn has no null: a value that may be missing has type `T?` and is `None` or `Some(value)`",
            )),
            "print" | "println" | "printf" | "puts" | "echo" | "console" => Some((
                "there is no global print",
                "output goes through the world: `fn main(w: World)` and then `w.out.print(\"...\")`",
            )),
            "self" => Some((
                "not inside a method",
                "`self` exists in methods, declared as `fn Type.name(self, ...)`",
            )),
            "this" => Some((
                "not a Tarn name",
                "the value a method is called on is `self`",
            )),
            "len" | "length" | "size" => {
                Some(("not a function", "the length is a method: `value.len()`"))
            }
            "string" | "to_string" | "toString" | "int" | "float" => Some((
                "not a function",
                "conversions: `str(x)` to text, `x.to_int()`, `x.to_float()`",
            )),
            "exit" => Some((
                "not a function",
                "return an `Int` from `main` to set the exit status",
            )),
            "input" | "readline" | "read_line" | "stdin" => Some((
                "not a function",
                "input comes from the world: `w.input.read_line()`",
            )),
            "args" | "argv" => Some(("not a name", "the arguments are in the world: `w.args`")),
            "elif" | "elsif" | "elseif" => Some(("not a keyword", "write `else if`")),
            _ => None,
        };
        if let Some((label, help)) = known {
            d = d.label(label).help(help);
        } else {
            let mut names = self.cx.value_names(self.m);
            for ctx in &self.fns {
                names.extend(
                    ctx.locals
                        .iter()
                        .map(|l| l.name.clone())
                        .filter(|n| !n.starts_with('<')),
                );
            }
            d = d.label("not found in this scope");
            if let Some(s) = suggest(name, names.iter()) {
                d = d.help(format!("did you mean `{s}`?"));
            } else if let Some(owner) = self.method_owner(name) {
                d = d.help(format!("`{name}` is a method of `{owner}`: call it on a value, as in `value.{name}(...)`"));
            }
        }
        self.cx.err(d);
    }

    /// A type that has a method with this name, for a hint.
    fn method_owner(&self, name: &str) -> Option<String> {
        let mut owners: Vec<String> = self
            .cx
            .methods
            .iter()
            .filter(|((_, n), f)| n == name && self.cx.sigs[f.0 as usize].public)
            .map(|((h, _), _)| self.cx.head_name(*h))
            .collect();
        owners.sort();
        owners.into_iter().next()
    }

    fn unknown_upper(&mut self, name: &str, span: Span) {
        let mut d = Diagnostic::error(span, format!("cannot find `{name}`"));
        let known = match name {
            "True" | "TRUE" => Some("the booleans are written `true` and `false`"),
            "False" | "FALSE" => Some("the booleans are written `true` and `false`"),
            "Null" | "NULL" | "Nil" | "NIL" | "Nothing" => Some(
                "Tarn has no null: a value that may be missing has type `T?` and is `None` or `Some(value)`",
            ),
            _ => None,
        };
        if let Some(help) = known {
            d = d.label("not a type or a variant").help(help);
        } else {
            let mut names = self.cx.type_names(self.m);
            for n in self.cx.type_names(self.m) {
                if let Some(TypeDef::Adt(id)) = self.cx.lookup_type(self.m, &n) {
                    names.extend(self.cx.adt(id).variants().iter().map(|v| v.name.clone()));
                }
            }
            d = d.label("no type or variant has this name");
            if let Some(s) = suggest(name, names.iter()) {
                d = d.help(format!("did you mean `{s}`?"));
            } else {
                d = d.note(
                    "a name that starts with an upper-case letter is a type or an enum variant",
                );
            }
        }
        self.cx.err(d);
    }

    pub fn find_variant(&mut self, name: &str, hint: Option<&Ty>) -> VariantLookup {
        if let Some(Ty::Adt(id, _, _)) = hint.map(|h| self.shallow(h))
            && let Some(v) = self.cx.variant_index(id, name)
        {
            return VariantLookup::Found(id, v);
        }
        let mut found = self.cx.variant_candidates(self.m, name);
        match found.len() {
            0 => VariantLookup::NotFound,
            1 => {
                let (id, v) = found.remove(0);
                VariantLookup::Found(id, v)
            }
            _ => VariantLookup::Ambiguous(found),
        }
    }

    pub fn ambiguous_variant(&mut self, name: &str, span: Span, found: &[(AdtId, u32)]) {
        let enums: Vec<String> = found
            .iter()
            .map(|(id, _)| self.cx.adt(*id).name.clone())
            .collect();
        let written: Vec<String> = enums.iter().map(|e| format!("`{e}.{name}`")).collect();
        self.cx.err(
            Diagnostic::error(
                span,
                format!(
                    "`{name}` is a variant of more than one enum: {}",
                    enums.join(", ")
                ),
            )
            .label("which one is meant?")
            .help(format!("write {}", written.join(" or "))),
        );
    }

    /// An upper-case name used as a value: a variant without fields.
    pub fn type_name_value(
        &mut self,
        name: &str,
        targs: &[ast::TypeExpr],
        hint: Option<&Ty>,
        span: Span,
    ) -> hir::Expr {
        let def = self.cx.lookup_type(self.m, name);
        if let Some(TypeDef::Adt(id)) = def
            && self.cx.is_struct(id)
        {
            let fields: Vec<String> = self
                .cx
                .adt(id)
                .fields()
                .iter()
                .map(|f| format!("{}: ...", f.name))
                .collect();
            self.cx.err(
                Diagnostic::error(span, format!("`{name}` is a struct, not a value"))
                    .label("the fields are missing")
                    .help(format!("build one with `{name}({})`", fields.join(", "))),
            );
            return self.error_expr(span);
        }
        match self.find_variant(name, hint) {
            VariantLookup::Found(adt, v) => {
                return self.variant(adt, v, None, None, name, hint, span);
            }
            VariantLookup::Ambiguous(found) => {
                self.ambiguous_variant(name, span, &found);
                return self.error_expr(span);
            }
            VariantLookup::NotFound => {}
        }
        let _ = targs;
        match def {
            Some(TypeDef::Adt(id)) => {
                let variants: Vec<String> = self
                    .cx
                    .adt(id)
                    .variants()
                    .iter()
                    .map(|v| format!("`{name}.{}`", v.name))
                    .collect();
                let mut d = Diagnostic::error(span, format!("`{name}` is a type, not a value"))
                    .label("an enum has values only through its variants");
                if !variants.is_empty() {
                    d = d.help(format!("its variants are {}", variants.join(", ")));
                }
                self.cx.err(d);
            }
            Some(TypeDef::Builtin(_)) => {
                self.cx.err(
                    Diagnostic::error(span, format!("`{name}` is a type, not a value"))
                        .label("a type cannot be used as a value"),
                );
            }
            None => self.unknown_upper(name, span),
        }
        self.error_expr(span)
    }

    /// The module or type that an expression names, if it names one.
    pub fn namespace<'e>(&mut self, e: &'e ast::Expr) -> Option<Ns<'e>> {
        match &e.kind {
            ExprKind::Name(n) => {
                if self.has_local(n) {
                    return None;
                }
                match self.value_def(n) {
                    Err(target) => {
                        self.cx.refer_to_module(e.span, target);
                        Some(Ns::Module(target))
                    }
                    Ok(_) => None,
                }
            }
            ExprKind::TypeName { name, args } => {
                let def = self.cx.lookup_type(self.m, name)?;
                // The name, without the type arguments that may follow it.
                let lo = e.span.lo as usize;
                self.cx
                    .refer_to_type(Span::new(e.span.file, lo, lo + name.len()), def);
                Some(Ns::Type(def, &args[..], e.span))
            }
            ExprKind::Field { base, name } if name.is_upper() => match self.namespace(base) {
                Some(Ns::Module(target)) => {
                    let def = self.cx.modules[target].types.get(&name.name).copied()?;
                    if let TypeDef::Adt(id) = def {
                        let (public, span) = (self.cx.adt(id).public, self.cx.adt(id).span);
                        self.cx.info.refs.push((name.span, span));
                        if !self.cx.visible(self.m, target, public) {
                            self.cx.private(name.span, &name.name, target, span);
                        }
                    }
                    Some(Ns::Type(def, &[], e.span))
                }
                _ => None,
            },
            _ => None,
        }
    }

    // ---- Fields ----

    /// Finds a field of a struct value: its index, type, whether it is
    /// `var`, and where it is declared. Reports what is wrong otherwise.
    pub fn field_of(
        &mut self,
        base: &hir::Expr,
        name: &ast::Ident,
    ) -> Option<(u32, Ty, bool, Span)> {
        let t = self.shallow(&base.ty);
        if t.is_error() {
            return None;
        }
        if let Ty::Adt(id, _, args) = &t {
            let adt = self.cx.adt(*id);
            if let Some(i) = adt.fields().iter().position(|f| f.name == name.name) {
                let f = &adt.fields()[i];
                let held = self.inf.held(args, [&f.ty]);
                let (ty, mutable, public, span, owner) = (
                    f.ty.subst(held.as_ref().unwrap_or(args)),
                    f.mutable,
                    f.public,
                    f.span,
                    adt.module as usize,
                );
                self.cx.info.refs.push((name.span, span));
                self.cx.info.hovers.push((
                    name.span,
                    format!("{}{}: {}", if mutable { "var " } else { "" }, name.name, ty),
                ));
                if !self.cx.visible(self.m, owner, public) {
                    let module = self.cx.modules[owner].name.clone();
                    let mut d = Diagnostic::error(
                        name.span,
                        format!("field `{}` of `{}` is private", name.name, adt_name(&t)),
                    )
                    .label("not visible here");
                    d = if self.cx.modules[owner].is_std {
                        d.note("it is an internal part of the standard library")
                    } else {
                        d.note_at(span, "declared here without `pub`").help(format!("mark the field `pub` in module `{module}`, or add a `pub` method that returns it"))
                    };
                    self.cx.err(d);
                }
                return Some((i as u32, ty, mutable, span));
            }
        }
        let shown = self.show(&t);
        let mut d = Diagnostic::error(name.span, format!("`{shown}` has no field `{}`", name.name));
        let is_method = self
            .cx
            .head_of(&t)
            .is_some_and(|h| self.cx.methods.contains_key(&(h, name.name.clone())));
        if is_method {
            d = d
                .label("this is a method")
                .help(format!("call it with parentheses: `.{}()`", name.name));
        } else if let Ty::Adt(id, _, _) = &t {
            let adt = self.cx.adt(*id);
            let names: Vec<String> = adt.fields().iter().map(|f| f.name.clone()).collect();
            d = d.label("no such field");
            if let Some(s) = suggest(&name.name, names.iter()) {
                d = d.help(format!("did you mean `{s}`?"));
            } else if !adt.variants().is_empty() {
                d = d.note("the fields of an enum variant are read with `match`");
            } else if !names.is_empty() {
                d = d.note(format!("its fields are: {}", names.join(", ")));
            }
        } else if matches!(t, Ty::Var(_)) {
            d = d
                .label("the type of this value is not known yet")
                .help("a type annotation on the value would help");
        } else if matches!(t, Ty::Tuple(_)) {
            d = d
                .label("no such field")
                .help("the elements of a tuple are read with `.0`, `.1`, ...");
        } else {
            d = d.label("only structs have fields");
        }
        self.cx.err(d);
        None
    }

    pub fn field_expr(
        &mut self,
        e: &ast::Expr,
        base: &ast::Expr,
        name: &ast::Ident,
        hint: Option<&Ty>,
    ) -> hir::Expr {
        let span = e.span;
        match self.namespace(base) {
            Some(Ns::Module(target)) => {
                let module = self.cx.modules[target].name.clone();
                if name.is_upper() {
                    // `namespace` found no such type, or this would be a type.
                    self.cx.err(
                        Diagnostic::error(
                            name.span,
                            format!("module `{module}` has no type `{}`", name.name),
                        )
                        .label("not found"),
                    );
                    return self.error_expr(span);
                }
                match self.cx.modules[target].values.get(&name.name).copied() {
                    Some(ValueDef::Fn(f)) => self.fn_ref(f, name.span),
                    Some(ValueDef::Const(c)) => {
                        let (public, decl) = (
                            self.cx.consts[c as usize].public,
                            self.cx.consts[c as usize].span,
                        );
                        if !self.cx.visible(self.m, target, public) {
                            self.cx.private(name.span, &name.name, target, decl);
                        }
                        self.const_expr(c, span)
                    }
                    None => {
                        self.no_module_item(target, name);
                        self.error_expr(span)
                    }
                }
            }
            Some(Ns::Type(def, targs, _)) => {
                let type_name = self.type_def_name(def);
                if name.is_upper() {
                    let found = match def {
                        TypeDef::Adt(id) => self.cx.variant_index(id, &name.name).map(|v| (id, v)),
                        TypeDef::Builtin(_) => None,
                    };
                    return match found {
                        Some((adt, v)) => {
                            let explicit = self.explicit_targs(def, targs, span);
                            self.variant(adt, v, explicit, None, &name.name, hint, span)
                        }
                        None => {
                            self.no_variant(def, name);
                            self.error_expr(span)
                        }
                    };
                }
                let head = self.head_of_def(def);
                let d = match head
                    .and_then(|h| self.cx.methods.get(&(h, name.name.clone())).copied())
                {
                    Some(_) => Diagnostic::error(
                        span,
                        format!("`{type_name}.{}` cannot be used as a value", name.name),
                    )
                    .label("a method or associated function is not a value")
                    .help(format!(
                        "call it, or wrap it in a lambda: `fn(x) => x.{}()`",
                        name.name
                    )),
                    None => Diagnostic::error(
                        name.span,
                        format!("`{type_name}` has no associated function `{}`", name.name),
                    )
                    .label("not found"),
                };
                self.cx.err(d);
                self.error_expr(span)
            }
            None => {
                if name.is_upper() {
                    let b = self.expr(base, None);
                    if !b.ty.is_error() {
                        self.cx.err(
                            Diagnostic::error(name.span, format!("`{}` is not a field", name.name))
                                .label("an upper-case name after a dot is a variant or a type")
                                .note("field names start with a lower-case letter"),
                        );
                    }
                    return self.error_expr(span);
                }
                let b = self.expr(base, None);
                match self.field_of(&b, name) {
                    Some((index, ty, _, _)) => {
                        self.mk(hir::ExprKind::Field(Box::new(b), index), ty, span)
                    }
                    None => self.error_expr(span),
                }
            }
        }
    }

    fn no_module_item(&mut self, target: usize, name: &ast::Ident) {
        let module = self.cx.modules[target].name.clone();
        let mut d = Diagnostic::error(
            name.span,
            format!("module `{module}` has no item `{}`", name.name),
        )
        .label("not found");
        if let Some(s) = suggest(&name.name, self.cx.modules[target].values.keys()) {
            d = d.help(format!("did you mean `{s}`?"));
        }
        self.cx.err(d);
    }

    fn no_variant(&mut self, def: TypeDef, name: &ast::Ident) {
        let type_name = self.type_def_name(def);
        let variants: Vec<String> = match def {
            TypeDef::Adt(id) => self
                .cx
                .adt(id)
                .variants()
                .iter()
                .map(|v| v.name.clone())
                .collect(),
            TypeDef::Builtin(_) => Vec::new(),
        };
        let mut d = Diagnostic::error(
            name.span,
            format!("`{type_name}` has no variant `{}`", name.name),
        );
        if variants.is_empty() {
            d = d.label(format!("`{type_name}` is not an enum"));
        } else if let Some(s) = suggest(&name.name, variants.iter()) {
            d = d.label("not found").help(format!("did you mean `{s}`?"));
        } else {
            d = d
                .label("not found")
                .note(format!("its variants are: {}", variants.join(", ")));
        }
        self.cx.err(d);
    }

    fn head_of_def(&self, def: TypeDef) -> Option<Head> {
        use super::Builtin;
        Some(match def {
            TypeDef::Adt(id) => Head::Adt(id),
            TypeDef::Builtin(Builtin::Int) => Head::Int,
            TypeDef::Builtin(Builtin::Float) => Head::Float,
            TypeDef::Builtin(Builtin::Bool) => Head::Bool,
            TypeDef::Builtin(Builtin::Str) => Head::Str,
            TypeDef::Builtin(Builtin::List) => Head::List,
            TypeDef::Builtin(Builtin::Never) => return None,
        })
    }

    /// Type arguments written after a type name: `Stack[Int].new()`.
    fn explicit_targs(
        &mut self,
        def: TypeDef,
        targs: &[ast::TypeExpr],
        span: Span,
    ) -> Option<Vec<Ty>> {
        if targs.is_empty() {
            return None;
        }
        let want = self.cx.type_arity(def);
        let out: Vec<Ty> = targs.iter().map(|t| self.ty(t)).collect();
        if out.len() != want {
            let name = self.type_def_name(def);
            self.cx.err(
                Diagnostic::error(
                    span,
                    format!(
                        "`{name}` takes {want} type argument{}, but {} {} given",
                        plural(want),
                        out.len(),
                        if out.len() == 1 { "was" } else { "were" }
                    ),
                )
                .label("wrong number of type arguments"),
            );
            return None;
        }
        Some(out)
    }

    // ---- Calls ----

    pub fn call(
        &mut self,
        e: &ast::Expr,
        callee: &ast::Expr,
        args: &[ast::Arg],
        hint: Option<&Ty>,
    ) -> hir::Expr {
        let span = e.span;
        match &callee.kind {
            ExprKind::Name(n) => {
                if let Some(id) = self.lookup(n, callee.span) {
                    let c = self.local_expr(id, callee.span);
                    return self.call_value(c, args, span);
                }
                match self.value_def(n) {
                    Ok(Some(ValueDef::Fn(f))) => {
                        self.call_fn(f, None, None, args, span, callee.span, hint)
                    }
                    Ok(Some(ValueDef::Const(_))) => {
                        self.cx.err(
                            Diagnostic::error(
                                callee.span,
                                format!("`{n}` is a constant, not a function"),
                            )
                            .label("cannot be called"),
                        );
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                    Ok(None) => {
                        self.unknown_name(n, callee.span);
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                    Err(_) => {
                        self.cx.err(
                            Diagnostic::error(
                                callee.span,
                                format!("`{n}` is a module, not a function"),
                            )
                            .label("cannot be called")
                            .help(format!("call one of its functions: `{n}.name(...)`")),
                        );
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                }
            }
            ExprKind::TypeName { name, args: targs } => {
                self.construct(None, name, callee.span, targs, args, hint, span)
            }
            ExprKind::Field { base, name } => self.call_member(base, name, args, hint, span),
            _ => {
                let c = self.expr(callee, None);
                self.call_value(c, args, span)
            }
        }
    }

    /// Checks arguments whose expected types are not known, after an error.
    fn loose_args(&mut self, args: &[ast::Arg]) {
        for a in args {
            self.expr(&a.value, None);
        }
    }

    fn call_value(&mut self, c: hir::Expr, args: &[ast::Arg], span: Span) -> hir::Expr {
        match self.shallow(&c.ty) {
            Ty::Fn(ps, r) => {
                let hargs = self.args(&ps, args, "the function", None, span);
                self.mk(
                    hir::ExprKind::CallValue {
                        callee: Box::new(c),
                        args: hargs,
                    },
                    *r,
                    span,
                )
            }
            Ty::Var(_) => {
                // Calling a value of unknown type makes it a function.
                let hargs: Vec<hir::Expr> =
                    args.iter().map(|a| self.expr(&a.value, None)).collect();
                let ret = self.inf.fresh();
                let want = Ty::Fn(
                    hargs.iter().map(|a| a.ty.clone()).collect(),
                    Box::new(ret.clone()),
                );
                self.inf.unify(&c.ty, &want);
                self.too_large_at(c.span);
                self.mk(
                    hir::ExprKind::CallValue {
                        callee: Box::new(c),
                        args: hargs,
                    },
                    ret,
                    span,
                )
            }
            Ty::Error => {
                self.loose_args(args);
                self.error_expr(span)
            }
            other => {
                self.cx.err(
                    Diagnostic::error(
                        c.span,
                        format!("a value of type `{}` cannot be called", self.show(&other)),
                    )
                    .label("not a function"),
                );
                self.loose_args(args);
                self.error_expr(span)
            }
        }
    }

    /// A list of types for a note, which is at most [`FULL`] characters
    /// with all of them: each type whole if they are no more than that
    /// together, and otherwise the beginning of each, of as many as there
    /// is room for, and the number of the others.
    fn show_all(&self, types: &[Ty]) -> String {
        let whole: Vec<String> = types.iter().map(|t| self.show(t)).collect();
        let length = |texts: &[String]| texts.iter().map(|t| t.chars().count() + 2).sum::<usize>();
        if length(&whole) <= FULL {
            return whole.join(", ");
        }
        // A name and what follows it tell a parameter from the next.
        const EACH: usize = 60;
        let mut shown: Vec<String> = Vec::new();
        for text in whole {
            let text = clip(text, EACH);
            if length(&shown) + text.chars().count() > FULL - 20 {
                break;
            }
            shown.push(text);
        }
        match types.len() - shown.len() {
            0 => shown.join(", "),
            more => format!("{}, and {more} more", shown.join(", ")),
        }
    }

    /// Checks the arguments of a call against the parameter types.
    fn args(
        &mut self,
        params: &[Ty],
        args: &[ast::Arg],
        what: &str,
        def: Option<Span>,
        call: Span,
    ) -> Vec<hir::Expr> {
        for a in args {
            if let Some(n) = &a.name {
                self.cx.err(
                    Diagnostic::error(n.span, "arguments are given by position, not by name")
                        .label(format!("remove `{}:`", n.name))
                        .note("names are used only when building a struct: `Point(x: 1, y: 2)`"),
                );
            }
        }
        if params.len() != args.len() {
            let at = match (args.first(), args.last()) {
                (Some(a), Some(b)) => a.value.span.to(b.value.span),
                _ => Span::new(
                    call.file,
                    call.hi.saturating_sub(2) as usize,
                    call.hi as usize,
                ),
            };
            let mut d = Diagnostic::error(
                at,
                format!(
                    "{what} takes {} argument{}, but {} {} given",
                    params.len(),
                    plural(params.len()),
                    args.len(),
                    if args.len() == 1 { "was" } else { "were" }
                ),
            )
            .label(if args.len() > params.len() {
                "too many arguments"
            } else {
                "too few arguments"
            });
            if let Some(s) = def {
                d = d.note_at(s, "declared here");
            }
            if !params.is_empty() {
                d = d.note(format!("the parameters are: {}", self.show_all(params)));
            }
            self.cx.err(d);
        }
        // Lambdas go last: the other arguments may decide their types.
        let is_lambda = |a: &ast::Arg| {
            let mut inner = &a.value;
            while let ExprKind::Paren(e) = &inner.kind {
                inner = e;
            }
            matches!(inner.kind, ExprKind::Lambda { .. })
        };
        let mut out: Vec<Option<hir::Expr>> = args.iter().map(|_| None).collect();
        for pass in [false, true] {
            for (i, a) in args.iter().enumerate() {
                if is_lambda(a) != pass {
                    continue;
                }
                out[i] = Some(match params.get(i) {
                    Some(p) => self.check(
                        &a.value,
                        p,
                        Why::Arg {
                            what: what.to_string(),
                            def,
                        },
                    ),
                    None => self.expr(&a.value, None),
                });
            }
        }
        out.into_iter().flatten().collect()
    }

    /// A call of a declared function. `recv` is the value a method is
    /// called on; `owner_targs` are the type arguments of the owner type
    /// when they are known.
    #[allow(clippy::too_many_arguments)]
    fn call_fn(
        &mut self,
        f: FnId,
        recv: Option<hir::Expr>,
        owner_targs: Option<Vec<Ty>>,
        args: &[ast::Arg],
        span: Span,
        name_span: Span,
        hint: Option<&Ty>,
    ) -> hir::Expr {
        let sig = &self.cx.sigs[f.0 as usize];
        let (module, public, decl, qual, n) = (
            sig.module,
            sig.public,
            sig.span,
            sig.qual.clone(),
            sig.type_params.len(),
        );
        self.cx.info.refs.push((name_span, decl));
        self.cx.info.hovers.push((name_span, self.cx.sig_text(f)));
        if !self.cx.visible(self.m, module, public) {
            self.cx.private(name_span, &qual, module, decl);
        }
        let mut targs: Vec<Ty> = (0..n).map(|_| self.inf.fresh()).collect();
        for (i, t) in owner_targs.into_iter().flatten().enumerate() {
            if i < n {
                targs[i] = t;
            }
        }
        let sig = &self.cx.sigs[f.0 as usize];
        if let Some(held) = self.inf.held(&targs, sig.params.iter().chain([&sig.ret])) {
            targs = held;
        }
        let params: Vec<Ty> = sig.params.iter().map(|p| p.subst(&targs)).collect();
        let ret = sig.ret.subst(&targs);
        // Only a hint: a mismatch is reported by whoever expects `h`. A
        // result that is too large (SPEC 16) is not gone through for it:
        // with unknowns for its type arguments it is small to hold and as
        // long to compare as to write out, 9,000 times a type of 8,191
        // parts took a minute. The call gets its error as an expression.
        if let Some(h) = hint
            && !self.inf.is_too_large(&ret)
        {
            self.inf.unify(&ret, h);
            self.too_large_at(span);
        }
        let what = format!("`{qual}`");
        let mut hargs = Vec::new();
        let rest = match recv {
            Some(r) => {
                if let Some(p) = params.first() {
                    self.inf.unify(p, &r.ty);
                }
                hargs.push(r);
                &params[1.min(params.len())..]
            }
            None => &params[..],
        };
        hargs.extend(self.args(rest, args, &what, Some(decl), span));
        self.mk(
            hir::ExprKind::Call {
                func: f,
                targs,
                args: hargs,
            },
            ret,
            span,
        )
    }

    fn call_member(
        &mut self,
        base: &ast::Expr,
        name: &ast::Ident,
        args: &[ast::Arg],
        hint: Option<&Ty>,
        span: Span,
    ) -> hir::Expr {
        match self.namespace(base) {
            Some(Ns::Module(target)) => {
                if name.is_upper() {
                    return self.construct(
                        Some(target),
                        &name.name,
                        name.span,
                        &[],
                        args,
                        hint,
                        span,
                    );
                }
                match self.cx.modules[target].values.get(&name.name).copied() {
                    Some(ValueDef::Fn(f)) => {
                        self.call_fn(f, None, None, args, span, name.span, hint)
                    }
                    Some(ValueDef::Const(_)) => {
                        self.cx.err(
                            Diagnostic::error(
                                name.span,
                                format!("`{}` is a constant, not a function", name.name),
                            )
                            .label("cannot be called"),
                        );
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                    None => {
                        self.no_module_item(target, name);
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                }
            }
            Some(Ns::Type(def, targs, tspan)) => {
                let type_name = self.type_def_name(def);
                let explicit = self.explicit_targs(def, targs, tspan);
                if name.is_upper() {
                    let found = match def {
                        TypeDef::Adt(id) => self.cx.variant_index(id, &name.name).map(|v| (id, v)),
                        TypeDef::Builtin(_) => None,
                    };
                    return match found {
                        Some((adt, v)) => {
                            self.variant(adt, v, explicit, Some(args), &name.name, hint, span)
                        }
                        None => {
                            self.no_variant(def, name);
                            self.loose_args(args);
                            self.error_expr(span)
                        }
                    };
                }
                let head = self.head_of_def(def);
                match head.and_then(|h| self.cx.methods.get(&(h, name.name.clone())).copied()) {
                    Some(f) if !self.cx.sigs[f.0 as usize].is_method => {
                        self.call_fn(f, None, explicit, args, span, name.span, hint)
                    }
                    Some(_) => {
                        self.cx.err(
                            Diagnostic::error(
                                name.span,
                                format!("`{}` is a method: it is called on a value", name.name),
                            )
                            .label(format!("called on the type `{type_name}`"))
                            .help(format!(
                                "write `value.{}(...)`, where `value` is a `{type_name}`",
                                name.name
                            )),
                        );
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                    None => {
                        let mut d = Diagnostic::error(
                            name.span,
                            format!("`{type_name}` has no associated function `{}`", name.name),
                        )
                        .label("not found");
                        let names: Vec<String> =
                            head.map(|h| self.cx.method_names(h)).unwrap_or_default();
                        if let Some(s) = suggest(&name.name, names.iter()) {
                            d = d.help(format!("did you mean `{s}`?"));
                        }
                        self.cx.err(d);
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                }
            }
            None => {
                let recv = self.expr(base, None);
                let t = self.shallow(&recv.ty);
                if t.is_error() {
                    self.loose_args(args);
                    return self.error_expr(span);
                }
                let head = self.cx.head_of(&t);
                let found =
                    head.and_then(|h| self.cx.methods.get(&(h, name.name.clone())).copied());
                match found {
                    Some(f) if self.cx.sigs[f.0 as usize].is_method => {
                        let owner_targs = match &t {
                            Ty::List(e) => vec![(**e).clone()],
                            Ty::Adt(_, _, a) => a.clone(),
                            _ => Vec::new(),
                        };
                        self.call_fn(
                            f,
                            Some(recv),
                            Some(owner_targs),
                            args,
                            span,
                            name.span,
                            hint,
                        )
                    }
                    Some(_) => {
                        let type_name = head.map(|h| self.cx.head_name(h)).unwrap_or_default();
                        self.cx.err(
                            Diagnostic::error(
                                name.span,
                                format!("`{}` is not a method: it takes no `self`", name.name),
                            )
                            .label("called on a value")
                            .help(format!(
                                "call it on the type: `{type_name}.{}(...)`",
                                name.name
                            )),
                        );
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                    None => {
                        self.no_method(&t, head, name);
                        self.loose_args(args);
                        self.error_expr(span)
                    }
                }
            }
        }
    }

    fn no_method(&mut self, t: &Ty, head: Option<Head>, name: &ast::Ident) {
        let shown = self.show(t);
        let n = name.name.as_str();
        if matches!(t, Ty::Var(_)) {
            self.cx.err(Diagnostic::error(name.span, format!("cannot call `{n}` here: the type of the value is not known yet"))
                .label("which type's method is this?")
                .help("write the type where the value is declared, for example `let xs: List[Int] = []` or `fn(s: Str) => ...`"));
            self.poison(t);
            return;
        }
        let mut d = Diagnostic::error(name.span, format!("`{shown}` has no method `{n}`"));
        if let Ty::Adt(id, _, _) = t
            && let Some(f) = self.cx.adt(*id).fields().iter().find(|f| f.name == n)
            && matches!(f.ty, Ty::Fn(..))
        {
            self.cx.err(
                d.label("this is a field that holds a function")
                    .help(format!(
                        "to call the function in the field, write `(value.{n})(...)`"
                    )),
            );
            return;
        }
        let names: Vec<String> = head.map(|h| self.cx.method_names(h)).unwrap_or_default();
        let is_option = matches!(t, Ty::Adt(id, _, _) if Some(*id) == self.cx.program.lang.option);
        let inner_has = match t {
            Ty::Adt(_, _, args) if is_option => self
                .cx
                .head_of(&args[0])
                .is_some_and(|h| self.cx.methods.contains_key(&(h, n.to_string()))),
            _ => false,
        };
        let alias = match (n, t) {
            ("length" | "size" | "count", Ty::List(_) | Ty::Str | Ty::Adt(..)) => Some("len"),
            ("append" | "add" | "push_back", Ty::List(_)) => Some("push"),
            ("put" | "insert", Ty::Adt(..)) => Some("set"),
            ("contains_key" | "has_key" | "contains", Ty::Adt(..)) => Some("has"),
            ("delete" | "erase", Ty::Adt(..) | Ty::List(_)) => Some("remove"),
            ("substring" | "substr", Ty::Str) => Some("slice"),
            ("upper" | "to_uppercase" | "toUpperCase", Ty::Str) => Some("to_upper"),
            ("lower" | "to_lowercase" | "toLowerCase", Ty::Str) => Some("to_lower"),
            ("strip", Ty::Str) => Some("trim"),
            ("index_of" | "indexOf", Ty::Str) => Some("find"),
            ("for_each" | "forEach" | "iter", Ty::List(_)) => Some("each"),
            ("reduce", Ty::List(_)) => Some("fold"),
            ("parse" | "parse_int", Ty::Str) => Some("to_int"),
            _ => None,
        };
        d = if inner_has {
            d.label("the value may be `None`").help(format!("open the option first: `if let Some(x) = ...`, `match`, or `.unwrap_or(...)`; then call `.{n}()`"))
        } else if matches!(n, "to_string" | "to_str" | "toString" | "str") {
            d.label("not found")
                .help("text of any value: `str(value)`, or put it in a string: `\"{value}\"`")
        } else if let Some(a) = alias.filter(|a| names.iter().any(|m| m == a)) {
            d.label("not found")
                .help(format!("the method is called `{a}`"))
        } else if let Some(s) = suggest(n, names.iter()) {
            d.label("not found").help(format!("did you mean `{s}`?"))
        } else if head.is_none() {
            d.label("this type has no methods")
        } else {
            d.label("not found")
        };
        self.cx.err(d);
    }

    // ---- Construction ----

    /// `Name(...)`: a struct, or else a variant.
    #[allow(clippy::too_many_arguments)]
    fn construct(
        &mut self,
        module: Option<usize>,
        name: &str,
        name_span: Span,
        targs: &[ast::TypeExpr],
        args: &[ast::Arg],
        hint: Option<&Ty>,
        span: Span,
    ) -> hir::Expr {
        let def = match module {
            Some(target) => {
                let def = self.cx.modules[target].types.get(name).copied();
                if let Some(TypeDef::Adt(id)) = def {
                    let (public, decl) = (self.cx.adt(id).public, self.cx.adt(id).span);
                    if !self.cx.visible(self.m, target, public) {
                        self.cx.private(name_span, name, target, decl);
                    }
                }
                def
            }
            None => self.cx.lookup_type(self.m, name),
        };
        if let Some(TypeDef::Adt(id)) = def
            && self.cx.is_struct(id)
        {
            let explicit = self.explicit_targs(TypeDef::Adt(id), targs, name_span);
            return self.struct_value(id, explicit, args, hint, span, name_span);
        }
        if module.is_none() {
            match self.find_variant(name, hint) {
                VariantLookup::Found(adt, v) => {
                    return self.variant(adt, v, None, Some(args), name, hint, span);
                }
                VariantLookup::Ambiguous(found) => {
                    self.ambiguous_variant(name, name_span, &found);
                    self.loose_args(args);
                    return self.error_expr(span);
                }
                VariantLookup::NotFound => {}
            }
        }
        match def {
            Some(TypeDef::Adt(id)) => {
                let variants: Vec<String> = self
                    .cx
                    .adt(id)
                    .variants()
                    .iter()
                    .map(|v| format!("`{name}.{}`", v.name))
                    .collect();
                let mut d = Diagnostic::error(
                    name_span,
                    format!("`{name}` is an enum; it is built through one of its variants"),
                )
                .label("not a variant");
                if !variants.is_empty() {
                    d = d.help(format!("its variants are {}", variants.join(", ")));
                }
                self.cx.err(d);
            }
            Some(TypeDef::Builtin(b)) => {
                let mut d =
                    Diagnostic::error(name_span, format!("`{name}` is a type, not a function"))
                        .label("cannot be called");
                d = match b {
                    super::Builtin::Int => {
                        d.help("to convert: `x.to_int()` on a `Float` or a `Str`")
                    }
                    super::Builtin::Float => {
                        d.help("to convert: `x.to_float()` on an `Int` or a `Str`")
                    }
                    super::Builtin::Str => d.help("to convert any value to text: `str(x)`"),
                    super::Builtin::List => d.help("a list is written with brackets: `[1, 2, 3]`"),
                    _ => d,
                };
                self.cx.err(d);
            }
            None => match module {
                Some(target) => {
                    let m = self.cx.modules[target].name.clone();
                    let mut d =
                        Diagnostic::error(name_span, format!("module `{m}` has no type `{name}`"))
                            .label("not found");
                    if let Some(s) = suggest(name, self.cx.modules[target].types.keys()) {
                        d = d.help(format!("did you mean `{s}`?"));
                    }
                    self.cx.err(d);
                }
                None => self.unknown_upper(name, name_span),
            },
        }
        self.loose_args(args);
        self.error_expr(span)
    }

    /// An enum variant, with or without arguments.
    #[allow(clippy::too_many_arguments)]
    pub fn variant(
        &mut self,
        adt: AdtId,
        v: u32,
        explicit: Option<Vec<Ty>>,
        args: Option<&[ast::Arg]>,
        name: &str,
        hint: Option<&Ty>,
        span: Span,
    ) -> hir::Expr {
        let n = self.cx.adt(adt).type_params.len();
        let targs = match explicit {
            Some(t) => t,
            None => (0..n).map(|_| self.inf.fresh()).collect(),
        };
        let ty = self.cx.adt_ty(adt, targs.clone());
        if let Some(h) = hint {
            self.inf.unify(&ty, h);
            self.too_large_at(span);
        }
        let decl = &self.cx.adt(adt).variants()[v as usize];
        let held = self.inf.held(&targs, &decl.fields);
        let with = held.as_ref().unwrap_or(&targs);
        let fields: Vec<Ty> = decl.fields.iter().map(|f| f.subst(with)).collect();
        let decl_span = decl.span;
        self.cx.info.refs.push((span, decl_span));
        let hargs = match args {
            None => {
                if !fields.is_empty() {
                    let holes = vec!["..."; fields.len()].join(", ");
                    self.cx.err(
                        Diagnostic::error(
                            span,
                            format!(
                                "`{name}` needs {} value{}",
                                fields.len(),
                                plural(fields.len())
                            ),
                        )
                        .label(format!("written `{name}({holes})`"))
                        .note_at(decl_span, "the variant is declared here"),
                    );
                }
                Vec::new()
            }
            Some(a) => {
                if fields.is_empty() {
                    self.cx.err(
                        Diagnostic::error(span, format!("`{name}` has no fields"))
                            .label("remove the parentheses")
                            .note_at(decl_span, "the variant is declared here"),
                    );
                    self.loose_args(a);
                    Vec::new()
                } else {
                    self.args(&fields, a, &format!("`{name}`"), Some(decl_span), span)
                }
            }
        };
        if hargs.len() != fields.len() {
            return self.mk(hir::ExprKind::Unit, ty, span);
        }
        self.mk(
            hir::ExprKind::Variant {
                adt,
                variant: v,
                args: hargs,
            },
            ty,
            span,
        )
    }

    fn struct_value(
        &mut self,
        id: AdtId,
        explicit: Option<Vec<Ty>>,
        args: &[ast::Arg],
        hint: Option<&Ty>,
        span: Span,
        name_span: Span,
    ) -> hir::Expr {
        let adt = self.cx.adt(id);
        let name = adt.name.clone();
        let owner = adt.module as usize;
        let decl_span = adt.span;
        let n = adt.type_params.len();
        let fields: Vec<(String, Ty, bool, Span)> = adt
            .fields()
            .iter()
            .map(|f| (f.name.clone(), f.ty.clone(), f.public, f.span))
            .collect();
        self.cx.info.refs.push((name_span, decl_span));
        let targs = match explicit {
            Some(t) => t,
            None => (0..n).map(|_| self.inf.fresh()).collect(),
        };
        let ty = self.cx.adt_ty(id, targs.clone());
        if let Some(h) = hint {
            self.inf.unify(&ty, h);
            self.too_large_at(span);
        }
        if let Some(private) = fields.iter().find(|f| !self.cx.visible(self.m, owner, f.2)) {
            let module = self.cx.modules[owner].name.clone();
            let mut d = Diagnostic::error(
                name_span,
                format!(
                    "`{name}` cannot be built here: its field `{}` is private",
                    private.0
                ),
            )
            .label(format!("only module `{module}` can build it"));
            d = if self.cx.modules[owner].is_std {
                d.note("values of this type are handed out by the standard library, starting from the `World` given to `main`")
            } else {
                d.note_at(private.3, "this field is not `pub`")
                    .help(format!(
                        "call a `pub` function of module `{module}` that builds the value"
                    ))
            };
            self.cx.err(d);
            self.loose_args(args);
            return self.mk(hir::ExprKind::Unit, ty, span);
        }
        let mut out: Vec<(u32, hir::Expr)> = Vec::new();
        let mut told_positional = false;
        let mut bad = false;
        for a in args {
            let Some(an) = &a.name else {
                if !told_positional {
                    let shape: Vec<String> =
                        fields.iter().map(|f| format!("{}: ...", f.0)).collect();
                    self.cx.err(
                        Diagnostic::error(
                            a.value.span,
                            format!("the fields of `{name}` are given by name"),
                        )
                        .label("which field is this?")
                        .help(format!("write `{name}({})`", shape.join(", "))),
                    );
                    told_positional = true;
                }
                bad = true;
                self.expr(&a.value, None);
                continue;
            };
            let Some(i) = fields.iter().position(|f| f.0 == an.name) else {
                let mut d =
                    Diagnostic::error(an.span, format!("`{name}` has no field `{}`", an.name))
                        .label("no such field");
                if let Some(s) = suggest(&an.name, fields.iter().map(|f| &f.0)) {
                    d = d.help(format!("did you mean `{s}`?"));
                } else {
                    let all: Vec<&str> = fields.iter().map(|f| f.0.as_str()).collect();
                    d = d.note(format!("its fields are: {}", all.join(", ")));
                }
                self.cx.err(d);
                bad = true;
                self.expr(&a.value, None);
                continue;
            };
            if out.iter().any(|(j, _)| *j == i as u32) {
                self.cx.err(
                    Diagnostic::error(an.span, format!("field `{}` is given twice", an.name))
                        .label("already given"),
                );
                self.expr(&a.value, None);
                continue;
            }
            let held = self.inf.held(&targs, [&fields[i].1]);
            let want = fields[i].1.subst(held.as_ref().unwrap_or(&targs));
            let v = self.check(&a.value, &want, Why::Field(fields[i].3));
            out.push((i as u32, v));
        }
        let missing: Vec<String> = fields
            .iter()
            .enumerate()
            .filter(|(i, _)| !out.iter().any(|(j, _)| *j == *i as u32))
            .map(|(_, f)| format!("`{}`", f.0))
            .collect();
        if !missing.is_empty() && !told_positional {
            let at = Span::new(
                span.file,
                span.hi.saturating_sub(1) as usize,
                span.hi as usize,
            );
            self.cx.err(
                Diagnostic::error(
                    at,
                    format!(
                        "missing field{} {} of `{name}`",
                        plural(missing.len()),
                        missing.join(", ")
                    ),
                )
                .label("every field needs a value")
                .note_at(decl_span, "the struct is declared here"),
            );
        }
        if bad || !missing.is_empty() {
            return self.mk(hir::ExprKind::Unit, ty, span);
        }
        self.mk(
            hir::ExprKind::Struct {
                adt: id,
                fields: out,
            },
            ty,
            span,
        )
    }
}

fn adt_name(t: &Ty) -> String {
    match t {
        Ty::Adt(_, name, _) => name.to_string(),
        other => other.to_string(),
    }
}
