//! Types that are too large (SPEC 16).
//!
//! A type may have at most [`MAX_PARTS`] parts. Nothing but the length of a
//! program limits its types otherwise: thirty bindings that each pair the
//! one before, `let b = (a, a)`, make a type of 2^31 parts, and the checker,
//! which holds a type as a tree, would be busy with it until the memory is
//! gone. So every place where a type can get larger than the types it is
//! made of is looked at when it is checked:
//!
//! - a type that is written ([`Checker::resolve_type`]);
//! - the type of an expression, of a parameter or the result of a lambda,
//!   and of what a pattern takes apart (`Body::fit`);
//! - what an unknown type stands for, and the types above that still had
//!   unknowns in them when they were looked at (`infer.rs`);
//! - the types of every instance of a generic function or type, which are
//!   those of the declaration with the type arguments in place of the
//!   parameters (`instances.rs`).
//!
//! The place gets one error and its type becomes [`Ty::Error`], so that
//! nothing is built on it and nothing more is said about it. Nor is
//! anything said about what would have been known through it:
//!
//! - an unknown that is given up for the size of what it would stand for
//!   takes the unknowns of that with it, and so does every type that it
//!   meets afterwards (`Infer::lose`, `Infer::meet_error`);
//! - where the type of an expression is refused, the unknowns of the type
//!   that was expected of it are given up (`Body::expr`), and where the
//!   result type of a function is written too large, those of what is
//!   returned (`Body::coerce`);
//! - a lambda that is passed where a type was given up has parameters and
//!   a result that are not asked for;
//! - the unknowns that are parts of a type that is refused are not asked
//!   for if they stay unknown (`Infer::excuse`): a list of which nothing
//!   was known but that it is an element of the tuple that was too large.
//!   They are not given up, so another type that they are parts of is
//!   measured and has its error like any other. The same holds for the
//!   unknowns of a type that meets one that had its error
//!   (`Infer::meet_error`): `[]` that is given to a variable whose
//!   written type was refused.
//!
//! No more than that: a type that cannot be told for another reason is the
//! error that it always is, inside the expression that had this one too
//! (`Body::finish`), or fixing the one error would bring others to light.
//!
//! That bounds the types the checker keeps. It makes others on the way, and
//! none of those may be a tree of more than the limit either:
//!
//! - a declared type with type arguments in place of its parameters, before
//!   it is the type of anything, is ten thousand parts times ten thousand
//!   at worst. Where it would be too large, unknowns that are bound to the
//!   arguments are put in their place (`Infer::held`), and the type is
//!   found too large where it is used;
//! - a type that is only expected, of an argument say, is the type of
//!   nothing and so of any size. A message shows its beginning
//!   (`Infer::text`), and it is searched for unknowns without going through
//!   what an unknown stands for more than once (`Infer::open_in`);
//! - the result of a call that is too large is not compared with the type
//!   that is expected of the call (`Body::call_fn`). Everything else that
//!   is compared has one side that fits: the type of an expression that
//!   was checked.
//!
//! # Types in messages
//!
//! A message shows a type as it is written, whole, if that is at most
//! [`FULL`] characters. A longer one is not written out, and neither is
//! one that is too large to be. What is shown of it has a length with a
//! bound that does not depend on the type, [`WAY`] and [`SHOWN`] and a few
//! characters:
//!
//! - where two types are told apart (`expected ..., found ...`, the two
//!   sides of an operator), each is shown at the first place where they
//!   cannot be the same, with `...` for the types beside the way to it,
//!   and a note says so (`Infer::texts`): the beginnings of two long types
//!   are the same more often than not, and a message that shows the same
//!   text twice says nothing. The place is where unifying them stops, not
//!   where they are written differently: one of them may be unknown where
//!   the other is not. If they differ at the top, the beginning of each is
//!   what tells them apart, and that is shown; if they differ in how many
//!   types they have inside, at the top or at that place, their beginnings
//!   may be the same, and a note has the two numbers;
//! - a type of which a part is not known is shown at the first such part
//!   (`Infer::first_open`);
//! - of a way that is long, the inner levels are written and `...` stands
//!   for the outer ones, with a note that says how deep the place is
//!   (`Infer::around`): a way of ten thousand levels is ten thousand times
//!   `List[` otherwise;
//! - otherwise the first [`SHOWN`] characters are shown, and `...`, cut
//!   between two names and not inside one ([`clip`]).
//!
//! A part that had an error of its own is written `_`, as one that is not
//! known ([`written`]). A text that is cut is never offered as something to
//! write: the help for a type that cannot be told says where to write it
//! and gives the type as an example only where it is whole.

use super::Checker;
use super::infer::{Infer, Size, parts_with};
use super::instances::MAX_PARTS;
use crate::diag::Diagnostic;
use crate::source::Span;
use crate::types::Ty;

/// Whose type is too large.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Large {
    /// A type as it is written.
    Written,
    Expr,
    /// A parameter of a lambda; the span is its name.
    Param,
    /// The result of a lambda.
    Result,
    /// What a pattern is matched against.
    Pattern,
    /// A type that came up while the place was checked: what a type
    /// argument or another unknown part of a type would have to be.
    Inside,
}

/// A message shows a type in full if it is written with at most this many
/// characters: twelve lines of a terminal, which is more than a type of an
/// ordinary program has, a tuple of a hundred numbers included.
pub(super) const FULL: usize = 1000;

/// The characters that a message shows of a type that is longer than
/// that, or that cannot be written out at all (SPEC 16).
pub(super) const SHOWN: usize = 240;

/// The most characters that a message writes for the types around a place
/// inside a type (`Infer::around`): the place itself, at most [`SHOWN`]
/// more, is what the message is about.
pub(super) const WAY: usize = 120;

/// A type as it is shown in a message, if nothing in it is unknown.
pub(super) fn text(ty: &Ty) -> String {
    cut(written(ty))
}

/// A type as a message writes it. A part that has had its error is written
/// as one that is not known, `_`: it is not known, and the mark that a
/// type has for it otherwise is one that nothing explains to the reader.
pub(super) fn written(ty: &Ty) -> String {
    fn has_error(ty: &Ty) -> bool {
        match ty {
            Ty::Error => true,
            Ty::List(t) => has_error(t),
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => ts.iter().any(has_error),
            Ty::Fn(ps, r) => ps.iter().any(has_error) || has_error(r),
            _ => false,
        }
    }
    fn blank(ty: &Ty) -> Ty {
        match ty {
            Ty::Error => Ty::Var(0),
            Ty::List(t) => Ty::List(Box::new(blank(t))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(blank).collect()),
            Ty::Fn(ps, r) => Ty::Fn(ps.iter().map(blank).collect(), Box::new(blank(r))),
            Ty::Adt(id, name, ts) => Ty::Adt(*id, name.clone(), ts.iter().map(blank).collect()),
            _ => ty.clone(),
        }
    }
    // Hardly any type has one, and the others are written as they are.
    if has_error(ty) {
        blank(ty).to_string()
    } else {
        ty.to_string()
    }
}

/// The text of a type as a message shows it: all of it, or its beginning
/// if it is long. One that fills a screen says no more than its beginning
/// does, and where two types are compared, the message goes to the place
/// where they differ instead (`Infer::texts`).
pub(super) fn cut(text: String) -> String {
    if text.chars().count() <= FULL {
        text
    } else {
        clip(text, SHOWN)
    }
}

/// A text for a message, cut where it gets long.
pub(super) fn brief(text: String, most: usize) -> String {
    if text.chars().count() <= most {
        return text;
    }
    let cut: String = text.chars().take(most).collect();
    format!("{cut}...")
}

/// The text of a type, cut where it gets long, but not inside a name:
/// half a name reads as another name. (A name that is longer than `most`
/// by itself is cut all the same.)
pub(super) fn clip(text: String, most: usize) -> String {
    let Some((end, next)) = text.char_indices().nth(most) else {
        return text;
    };
    let in_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut kept = &text[..end];
    if in_name(next) {
        let before = kept.trim_end_matches(in_name);
        if !before.is_empty() {
            kept = before;
        }
    }
    // Nor inside the arrow of a function type.
    let kept = kept.strip_suffix('-').unwrap_or(kept);
    format!("{kept}...")
}

impl Checker<'_> {
    /// The error for a type of more than `MAX_PARTS` parts at `span`.
    pub(super) fn too_large(&self, span: Span, what: Large, size: &Size) -> Diagnostic {
        let message = match what {
            Large::Written => "this type is too large".to_string(),
            Large::Expr => "the type of this expression is too large".to_string(),
            Large::Param => {
                let file = self.map.file(span.file);
                let name = file
                    .text
                    .get(span.lo as usize..span.hi as usize)
                    .unwrap_or("");
                format!("the type of the parameter `{name}` is too large")
            }
            Large::Result => "the type of this lambda's result is too large".to_string(),
            Large::Pattern => "the type of what this pattern matches is too large".to_string(),
            Large::Inside => "a type gets too large here".to_string(),
        };
        let mut d = Diagnostic::error(span, message).label(size.label());
        if let Some(shape) = &size.shape {
            d = d.note(format!("it is {shape}"));
        }
        d.help("each type counts as one part, and each type inside it as another; build the value from a type that does not grow at every step, such as a `List`")
    }

    /// A written type as it is used: itself, or `Ty::Error` after an error
    /// if it has too many parts.
    pub(super) fn fit_written(&mut self, ty: Ty, span: Span) -> Ty {
        if is_leaf(&ty) {
            return ty;
        }
        let mut parts = 0;
        parts_with(&ty, &[], MAX_PARTS, &mut parts);
        if parts <= MAX_PARTS {
            return ty;
        }
        // No unknowns are written. A type with a name in it that was not
        // found has its error.
        let size = Infer::default().size(&ty);
        if !size.broken {
            let d = self.too_large(span, Large::Written, &size);
            self.err(d);
        }
        self.large_written.push(span);
        Ty::Error
    }
}

/// True for the types that have one part and nothing unknown.
#[inline]
pub(super) fn is_leaf(ty: &Ty) -> bool {
    match ty {
        Ty::List(_) | Ty::Tuple(_) | Ty::Fn(..) | Ty::Var(_) => false,
        Ty::Adt(_, _, args) => args.is_empty(),
        _ => true,
    }
}
