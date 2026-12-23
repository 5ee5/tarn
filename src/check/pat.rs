//! Checking patterns against the type of the value they match.

use std::rc::Rc;

use super::body::Body;
use super::large::Large;
use super::{TypeDef, plural, suggest};
use crate::ast::{self, PatKind};
use crate::diag::Diagnostic;
use crate::hir;
use crate::source::Span;
use crate::types::{AdtId, Ty};

impl Body<'_, '_> {
    /// Checks a pattern and declares the names it binds.
    pub fn pattern(&mut self, p: &ast::Pattern, ty: &Ty) -> hir::Pat {
        let mut seen = Vec::new();
        let before = self.cx.diags.len();
        let pat = self.pat(p, ty, &mut seen, false);
        self.too_large_at(p.span);
        self.pat_bad = self.cx.diags.len() > before;
        pat
    }

    fn pat(
        &mut self,
        p: &ast::Pattern,
        ty: &Ty,
        seen: &mut Vec<(String, Span)>,
        in_or: bool,
    ) -> hir::Pat {
        match &p.kind {
            PatKind::Wildcard | PatKind::Error => hir::Pat::Wild,
            PatKind::Bind(name) => {
                if in_or {
                    // Reported once for each name, which is then declared
                    // so that its uses are not reported too.
                    if !seen.iter().any(|(n, _)| n == name) {
                        self.cx.err(
                            Diagnostic::error(
                                p.span,
                                format!("an alternative of `|` cannot bind the name `{name}`"),
                            )
                            .label("use `_` here")
                            .help("to use the value, write one arm for each alternative"),
                        );
                        seen.push((name.clone(), p.span));
                        self.declare(name, p.span, Ty::Error, false);
                    }
                    return hir::Pat::Wild;
                }
                if let Some((_, first)) = seen.iter().find(|(n, _)| n == name) {
                    let first = *first;
                    self.cx.err(
                        Diagnostic::error(
                            p.span,
                            format!("`{name}` is bound twice in one pattern"),
                        )
                        .label("second use")
                        .note_at(first, "first bound here"),
                    );
                    return hir::Pat::Wild;
                }
                seen.push((name.clone(), p.span));
                hir::Pat::Bind(self.declare(name, p.span, ty.clone(), false))
            }
            PatKind::Int { negative, value } => {
                self.literal(p, ty, &Ty::Int);
                let limit = if *negative {
                    1u64 << 63
                } else {
                    i64::MAX as u64
                };
                if *value > limit {
                    self.cx.err(
                        Diagnostic::error(p.span, "integer literal is too large")
                            .label("does not fit in a 64-bit Int"),
                    );
                    return hir::Pat::Wild;
                }
                hir::Pat::Int(if *negative {
                    (*value as i64).wrapping_neg()
                } else {
                    *value as i64
                })
            }
            PatKind::Char(c) => {
                self.literal(p, ty, &Ty::Int);
                hir::Pat::Int(*c as i64)
            }
            PatKind::Str { value, .. } => {
                self.literal(p, ty, &Ty::Str);
                hir::Pat::Str(Rc::from(&value[..]))
            }
            PatKind::Bool(b) => {
                self.literal(p, ty, &Ty::Bool);
                hir::Pat::Bool(*b)
            }
            PatKind::Tuple(items) => {
                let elems = match self.shallow(ty) {
                    Ty::Tuple(ts) if ts.len() == items.len() => ts,
                    Ty::Tuple(ts) => {
                        self.cx.err(
                            Diagnostic::error(
                                p.span,
                                format!(
                                    "this pattern has {} parts, but the value is a tuple of {}",
                                    items.len(),
                                    ts.len()
                                ),
                            )
                            .label(format!("the value is a `{}`", self.show(ty))),
                        );
                        vec![Ty::Error; items.len()]
                    }
                    Ty::Var(_) => {
                        let ts: Vec<Ty> = items.iter().map(|_| self.inf.fresh()).collect();
                        self.inf.unify(ty, &Ty::Tuple(ts.clone()));
                        ts
                    }
                    Ty::Error => vec![Ty::Error; items.len()],
                    other => {
                        self.cx.err(
                            Diagnostic::error(
                                p.span,
                                format!(
                                    "this pattern matches a tuple, but the value is `{}`",
                                    self.show(&other)
                                ),
                            )
                            .label("not a tuple"),
                        );
                        vec![Ty::Error; items.len()]
                    }
                };
                hir::Pat::Tuple(
                    items
                        .iter()
                        .zip(&elems)
                        .map(|(i, t)| self.pat(i, t, seen, in_or))
                        .collect(),
                )
            }
            PatKind::Or(alts) => {
                hir::Pat::Or(alts.iter().map(|a| self.pat(a, ty, seen, true)).collect())
            }
            PatKind::Variant {
                qualifier,
                name,
                args,
            } => self.variant_pat(p, ty, qualifier, name, args.as_deref(), seen, in_or),
        }
    }

    fn literal(&mut self, p: &ast::Pattern, ty: &Ty, lit: &Ty) {
        if !self.inf.unify(ty, lit) {
            self.cx.err(
                Diagnostic::error(
                    p.span,
                    format!(
                        "this pattern is `{lit}`, but the value is `{}`",
                        self.show(ty)
                    ),
                )
                .label(format!("a `{lit}` can never equal a `{}`", self.show(ty))),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn variant_pat(
        &mut self,
        p: &ast::Pattern,
        ty: &Ty,
        qualifier: &[ast::Ident],
        name: &ast::Ident,
        args: Option<&[ast::Pattern]>,
        seen: &mut Vec<(String, Span)>,
        in_or: bool,
    ) -> hir::Pat {
        let found = self.find_pattern_variant(p, ty, qualifier, name, args.is_some());
        let Some((adt, v)) = found else {
            // Still declare the names inside, so that their uses are not
            // reported as well.
            for a in args.into_iter().flatten() {
                self.pat(a, &Ty::Error, seen, in_or);
            }
            return hir::Pat::Wild;
        };
        let targs = match self.shallow(ty) {
            Ty::Adt(_, _, a) => a,
            _ => vec![Ty::Error; self.cx.adt(adt).type_params.len()],
        };
        let decl = &self.cx.adt(adt).variants()[v as usize];
        let held = self.inf.held(&targs, &decl.fields);
        let with = held.as_ref().unwrap_or(&targs);
        let fields: Vec<Ty> = decl.fields.iter().map(|f| f.subst(with)).collect();
        let decl_span = decl.span;
        self.cx.info.refs.push((name.span, decl_span));
        let given = args.map_or(0, |a| a.len());
        if given != fields.len() {
            let mut d = Diagnostic::error(
                p.span,
                format!(
                    "`{}` has {} field{}, but this pattern has {given}",
                    name.name,
                    fields.len(),
                    plural(fields.len())
                ),
            )
            .note_at(decl_span, "the variant is declared here");
            d = if fields.is_empty() {
                d.label("remove the parentheses")
            } else {
                let holes = vec!["_"; fields.len()].join(", ");
                d.label("one sub-pattern per field").help(format!(
                    "to ignore the fields, write `{}({holes})`",
                    name.name
                ))
            };
            self.cx.err(d);
        }
        let mut sub = Vec::new();
        for (i, a) in args.into_iter().flatten().enumerate() {
            // The type of a field can be larger than the type it is a
            // field of: `Deep[(T, T)]` in a variant of `Deep[T]`.
            let t = match fields.get(i) {
                Some(t) => self.fit(t.clone(), a.span, Large::Pattern),
                None => Ty::Error,
            };
            let h = self.pat(a, &t, seen, in_or);
            if i < fields.len() {
                sub.push(h);
            }
        }
        sub.resize(fields.len(), hir::Pat::Wild);
        hir::Pat::Variant {
            adt,
            variant: v,
            args: sub,
        }
    }

    /// Decides which variant a pattern names (SPEC 3.3).
    fn find_pattern_variant(
        &mut self,
        p: &ast::Pattern,
        ty: &Ty,
        qualifier: &[ast::Ident],
        name: &ast::Ident,
        has_args: bool,
    ) -> Option<(AdtId, u32)> {
        let t = self.shallow(ty);
        if let Some(type_name) = qualifier.last() {
            let def = if qualifier.len() == 1 {
                self.cx.lookup_type(self.m, &type_name.name)
            } else {
                let target = self
                    .cx
                    .module_path(self.m, &qualifier[..qualifier.len() - 1])?;
                self.cx.modules[target].types.get(&type_name.name).copied()
            };
            let Some(TypeDef::Adt(id)) = def else {
                let d = match def {
                    None => Diagnostic::error(
                        type_name.span,
                        format!("cannot find type `{}`", type_name.name),
                    )
                    .label("not found"),
                    Some(_) => Diagnostic::error(
                        type_name.span,
                        format!("`{}` is not an enum", type_name.name),
                    )
                    .label("has no variants"),
                };
                self.cx.err(d);
                return None;
            };
            let Some(v) = self.cx.variant_index(id, &name.name) else {
                self.not_a_variant(id, name);
                return None;
            };
            let n = self.cx.adt(id).type_params.len();
            let fresh: Vec<Ty> = (0..n).map(|_| self.inf.fresh()).collect();
            let want = self.cx.adt_ty(id, fresh);
            if !self.inf.unify(ty, &want) {
                self.cx.err(
                    Diagnostic::error(
                        p.span,
                        format!(
                            "this pattern matches a `{}`, but the value is `{}`",
                            type_name.name,
                            self.show(ty)
                        ),
                    )
                    .label("can never match"),
                );
                return None;
            }
            return Some((id, v));
        }
        match &t {
            Ty::Adt(id, _, _) if !self.cx.is_struct(*id) => {
                match self.cx.variant_index(*id, &name.name) {
                    Some(v) => Some((*id, v)),
                    None => {
                        self.not_a_variant(*id, name);
                        None
                    }
                }
            }
            Ty::Var(_) | Ty::Error => {
                let found = self.cx.variant_candidates(self.m, &name.name);
                match found.as_slice() {
                    [(id, v)] => {
                        let n = self.cx.adt(*id).type_params.len();
                        let fresh: Vec<Ty> = (0..n).map(|_| self.inf.fresh()).collect();
                        let want = self.cx.adt_ty(*id, fresh);
                        self.inf.unify(ty, &want);
                        Some((*id, *v))
                    }
                    [] => {
                        if !t.is_error() {
                            self.cx.err(
                                Diagnostic::error(
                                    name.span,
                                    format!("cannot find the variant `{}`", name.name),
                                )
                                .label("no enum in scope has this variant"),
                            );
                        }
                        None
                    }
                    many => {
                        if !t.is_error() {
                            let many = many.to_vec();
                            self.ambiguous_variant(&name.name, name.span, &many);
                        }
                        None
                    }
                }
            }
            other => {
                let shown = self.show(other);
                let mut d = Diagnostic::error(
                    p.span,
                    format!("this pattern matches an enum variant, but the value is `{shown}`"),
                )
                .label("can never match");
                if matches!(other, Ty::Adt(..)) {
                    d = d.note(
                        "a struct is not matched by a pattern; read its fields with `value.field`",
                    );
                } else if !has_args {
                    let lower = name.name.to_lowercase();
                    d = d
                        .note("a name that starts with an upper-case letter is an enum variant")
                        .help(format!(
                            "to bind the value to a name, write it in lower case: `{lower}`"
                        ));
                }
                self.cx.err(d);
                None
            }
        }
    }

    fn not_a_variant(&mut self, id: AdtId, name: &ast::Ident) {
        let adt = self.cx.adt(id);
        let variants: Vec<String> = adt.variants().iter().map(|v| v.name.clone()).collect();
        let mut d = Diagnostic::error(
            name.span,
            format!("`{}` is not a variant of `{}`", name.name, adt.name),
        );
        if let Some(s) = suggest(&name.name, variants.iter()) {
            d = d.label("not found").help(format!("did you mean `{s}`?"));
        } else {
            d = d
                .label("not found")
                .note(format!("its variants are: {}", variants.join(", ")));
        }
        self.cx.err(d);
    }
}
