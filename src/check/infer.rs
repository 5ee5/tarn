//! Type unknowns and unification.
//!
//! A type may have at most [`MAX_PARTS`] parts (SPEC 16), and what is known
//! about the unknowns is kept within that here. A type with unknowns in it
//! is small until they are bound: `(v, v)` has three parts, and as many as
//! twice the type that `v` turns out to be, and one more. Thirty unknowns
//! that are each bound to a pair of the one before stand for a type of 2^31
//! parts, though every binding is three parts long. So nothing here may walk
//! through bindings without knowing where the walk ends:
//!
//! - an unknown is bound only to a type of at most `MAX_PARTS` parts, counted
//!   through the bindings there are;
//! - what it is bound to is *watched*, as are the types the checker asks to
//!   have watched (those of the expressions and patterns of the program):
//!   the number of parts of a watched type is kept, and with each of its
//!   unknowns how many times it is in the type, so that binding an unknown
//!   adds to the number without a walk through the type.
//!
//! Where a number gets too high, the unknown that was about to be bound is
//! given up as [`Ty::Error`], and with it the unknowns of what it would have
//! stood for, which ends the growth and the messages that would follow from
//! it, and the checker is told ([`Infer::take_too_large`]).
//!
//! The work this adds to a binding is of two kinds:
//!
//! - an unknown that is bound to a type of more than one part costs one
//!   step for each time it is in a watched type and each unknown of what it
//!   is bound to. Each such step stands for a part that the type has from
//!   then on, so all of them together are no more than writing the watched
//!   types out, which the end of a body does anyway;
//! - an unknown that is bound to another unknown adds no part to anything,
//!   so it may cost nothing that depends on where it is: it is noted with
//!   the other unknown that this one is the same from now on
//!   ([`Holders::joined`]), in one step, and the types it is in are gone
//!   through when the other is bound to a type that has parts. (Copying its
//!   list instead took 2 GB for a hundred lines: ten thousand unknowns that
//!   were each bound to the next, with a list of twenty thousand places.)

use std::collections::HashSet;
use std::rc::Rc;

use super::instances::MAX_PARTS;
use super::large::{FULL, SHOWN, WAY, clip, written};
use crate::types::Ty;

/// Counting for a message stops here.
const MOST_COUNTED: usize = 1_000_000;

/// The unknown types of one function body and what is known about them.
#[derive(Default)]
pub struct Infer {
    /// What each unknown is bound to. A binding is held by a count so that
    /// unification can go through it while it binds others, without a copy.
    vars: Vec<Option<Rc<Ty>>>,
    /// Bound variables in the order they were bound, for undoing.
    trail: Vec<u32>,
    /// The types that must stay within the limit while their unknowns are
    /// bound. A bound unknown is watched too, as the type `Var`.
    watched: Vec<Watched>,
    /// For each unknown, the watched types it is in.
    held_by: Vec<Holders>,
    /// What one unification has added to `watched` and `held_by`, for
    /// undoing: the length `watched` had, the types that grew and by how
    /// much, and the unknowns whose lists got an entry.
    undo: Undo,
    /// What has grown past the limit and was not yet reported.
    too_large: Vec<TooLarge>,
    /// The unknowns that were given up because a type was too large, and
    /// the order in which they were, for undoing.
    given_up: HashSet<u32>,
    gave_up: Vec<u32>,
    /// The unknowns that were parts of a type when it was refused for its
    /// size, and the order in which they were noted, for undoing. They are
    /// unknowns like the others; only, if they stay unknown, that is not
    /// an error of its own ([`Infer::excuse`]).
    excused: HashSet<u32>,
    excusing: Vec<u32>,
}

struct Watched {
    ty: Ty,
    /// The number its place has for the checker; `None` for what an
    /// unknown stands for.
    place: Option<u32>,
    /// The number of parts, counted through the bindings there are.
    parts: usize,
}

/// The watched types that an unknown is in.
#[derive(Default)]
struct Holders {
    /// Each with the number of times; a type may be there more than once,
    /// and the times add up. The list of a bound unknown is the one it had
    /// when it was bound.
    own: Vec<(u32, u32)>,
    /// The unknowns that were bound to this one, each with the length `own`
    /// had then: the types they are in follow at that place, so that the
    /// whole list ([`Infer::holders`]) is in the order in which its entries
    /// came to this unknown.
    joined: Vec<(u32, u32)>,
}

#[derive(Default)]
struct Undo {
    watched: usize,
    grown: Vec<(u32, usize)>,
    added: Vec<Added>,
}

/// An entry that a unification has added to the lists of an unknown.
#[derive(Clone, Copy)]
enum Added {
    Own(u32),
    Joined(u32),
}

/// A type that got more than [`MAX_PARTS`] parts when an unknown was bound.
pub struct TooLarge {
    /// The place whose type it is, as given to [`Infer::watch`]; `None` if
    /// it is what an unknown would have stood for.
    pub place: Option<u32>,
    pub size: Size,
}

/// How large a type is, for a message.
pub struct Size {
    /// The number of parts, or one more than [`MOST_COUNTED`].
    pub parts: usize,
    /// The type with a letter for each type inside it that is within the
    /// limit, and what each letter stands for; `None` if that is not short.
    pub shape: Option<String>,
    /// Whether a part of the type is `Ty::Error`: something that has had
    /// its message, of which this type is then a consequence.
    pub broken: bool,
}

impl Size {
    /// `16383 parts, and a type may have 10000`.
    pub fn label(&self) -> String {
        let limit = format!("and a type may have {MAX_PARTS}");
        if self.parts > MOST_COUNTED {
            format!("more than {MOST_COUNTED} parts, {limit}")
        } else {
            format!("{} parts, {limit}", self.parts)
        }
    }
}

/// The note of a message that shows two types at the place where they
/// differ ([`Infer::texts`]).
pub const AROUND: &str = "the types are long: each is shown at the first place where they differ, with `...` for what is beside it";

/// A type as it is written around one place inside it ([`Infer::around`]).
pub struct Around {
    pub text: String,
    /// The number of types that the place is inside of.
    pub depth: usize,
    /// How many of those, from the top, are not written.
    pub left_out: usize,
    /// Whether the type at the place is cut short.
    pub cut: bool,
}

impl Around {
    /// The note for a way that is not written from the top.
    pub fn left_out(&self) -> Option<String> {
        (self.left_out > 0).then(|| {
            format!(
                "that place is {} types deep, and the `...` at the start stands for the outer {} of them",
                self.depth, self.left_out
            )
        })
    }
}

/// Takes the way that unification goes into two types, so that the place
/// where it stops can be told. Unification itself goes without one.
pub trait Way {
    fn down(&mut self, at: usize);
    fn up(&mut self);
}

impl Way for () {
    #[inline(always)]
    fn down(&mut self, _: usize) {}
    #[inline(always)]
    fn up(&mut self) {}
}

impl Way for Vec<u32> {
    fn down(&mut self, at: usize) {
        self.push(at as u32);
    }
    fn up(&mut self) {
        self.pop();
    }
}

impl Infer {
    pub fn fresh(&mut self) -> Ty {
        self.vars.push(None);
        self.held_by.push(Holders::default());
        Ty::Var(self.vars.len() as u32 - 1)
    }

    /// Follows bound variables at the top of the type only. The result is
    /// a copy: [`Infer::head`] is for looking at it.
    pub fn shallow(&self, ty: &Ty) -> Ty {
        self.head(ty).clone()
    }

    /// Replaces every bound variable in the type.
    pub fn zonk(&self, ty: &Ty) -> Ty {
        match ty {
            Ty::Var(v) => match &self.vars[*v as usize] {
                Some(bound) => self.zonk(bound),
                None => ty.clone(),
            },
            Ty::List(t) => Ty::List(Box::new(self.zonk(t))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| self.zonk(t)).collect()),
            Ty::Fn(ps, r) => Ty::Fn(
                ps.iter().map(|t| self.zonk(t)).collect(),
                Box::new(self.zonk(r)),
            ),
            Ty::Adt(id, name, ts) => {
                Ty::Adt(*id, name.clone(), ts.iter().map(|t| self.zonk(t)).collect())
            }
            _ => ty.clone(),
        }
    }

    /// Whether an unknown is written in a type, bound or not. A type
    /// without one is what it will be, and needs no copy of itself with
    /// the unknowns replaced.
    pub fn is_written_out(ty: &Ty) -> bool {
        match ty {
            Ty::Var(_) => false,
            Ty::List(t) => Infer::is_written_out(t),
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => ts.iter().all(Infer::is_written_out),
            Ty::Fn(ps, r) => ps.iter().all(Infer::is_written_out) && Infer::is_written_out(r),
            _ => true,
        }
    }

    /// The unbound variables of a type.
    pub fn unbound(&self, ty: &Ty, out: &mut Vec<u32>) {
        match ty {
            Ty::Var(v) => match &self.vars[*v as usize] {
                Some(bound) => self.unbound(bound, out),
                None => {
                    if !out.contains(v) {
                        out.push(*v)
                    }
                }
            },
            Ty::List(t) => self.unbound(t, out),
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => ts.iter().for_each(|t| self.unbound(t, out)),
            Ty::Fn(ps, r) => {
                ps.iter().for_each(|t| self.unbound(t, out));
                self.unbound(r, out)
            }
            _ => {}
        }
    }

    /// The unbound variables of a type that may be of any size: what a
    /// bound variable stands for is gone through once, however many times
    /// the variable is in the type.
    pub fn open_in(&self, ty: &Ty) -> Vec<u32> {
        fn go(inf: &Infer, ty: &Ty, bound: &mut HashSet<u32>, open: &mut Vec<u32>) {
            match ty {
                Ty::Var(v) => match &inf.vars[*v as usize] {
                    Some(to) => {
                        if bound.insert(*v) {
                            go(inf, to, bound, open)
                        }
                    }
                    None => open.push(*v),
                },
                Ty::List(t) => go(inf, t, bound, open),
                Ty::Tuple(ts) | Ty::Adt(_, _, ts) => {
                    ts.iter().for_each(|t| go(inf, t, bound, open))
                }
                Ty::Fn(ps, r) => {
                    ps.iter().for_each(|t| go(inf, t, bound, open));
                    go(inf, r, bound, open)
                }
                _ => {}
            }
        }
        let mut open = Vec::new();
        go(self, ty, &mut HashSet::new(), &mut open);
        open.sort_unstable();
        open.dedup();
        open
    }

    /// A type as a message shows it: with what is known in place of its
    /// unknowns, in full if that is at most [`FULL`] characters and cut to
    /// its first [`SHOWN`] otherwise. A type that is too large to write out
    /// is not written out for this.
    pub fn text(&self, ty: &Ty) -> String {
        self.beginning(ty, FULL).0
    }

    /// The text of a type, whole if that is at most `whole` characters and
    /// the type no larger than a type may be, and its first [`SHOWN`]
    /// characters otherwise; and whether it was cut.
    fn beginning(&self, ty: &Ty, whole: usize) -> (String, bool) {
        if self.is_too_large(ty) {
            let start = written(&self.start(ty, &mut { SHOWN }));
            return (clip(start, SHOWN), true);
        }
        let text = written(&self.zonk(ty));
        if text.chars().count() <= whole {
            (text, false)
        } else {
            (clip(text, SHOWN), true)
        }
    }

    /// The text of a type in full, if the type is no larger than a type
    /// may be and the text no longer than a message shows.
    pub fn whole(&self, ty: &Ty) -> Option<String> {
        if self.is_too_large(ty) {
            return None;
        }
        let text = written(&self.zonk(ty));
        (text.chars().count() <= FULL).then_some(text)
    }

    /// Two types that are not the same, as a message shows them, and what
    /// the message has to say in notes about how they are shown. Both are
    /// in full if they are short. Otherwise each is shown at the place
    /// where the two cannot be made the same, with `...` for what is
    /// around it, so that a cut never hides the difference.
    ///
    /// The place is the one at which unification stops, and it is found
    /// by unifying again: what was learned about the unknowns on the way
    /// there is what makes the two differ where one of them is written
    /// with unknowns, `(T, T)` against a pair of two types, and it is
    /// shown as it is known at that place. Nothing of it is kept.
    pub fn texts(&mut self, a: &Ty, b: &Ty) -> (String, String, Vec<String>) {
        if let (Some(a), Some(b)) = (self.whole(a), self.whole(b)) {
            return (a, b, Vec::new());
        }
        let before = self.begin();
        let mut way: Vec<u32> = Vec::new();
        let apart = if self.unify_inner(a, b, &mut way) {
            // They are the same, or can be: there is no such place.
            None
        } else {
            let (left, right) = (self.around(a, &way), self.around(b, &way));
            let lengths = Infer::lengths(self.place(a, &way), self.place(b, &way));
            Some((left, right, lengths))
        };
        self.undo_to(before);
        let Some((left, right, lengths)) = apart else {
            return (self.text(a), self.text(b), Vec::new());
        };
        let mut notes = Vec::new();
        if !way.is_empty() {
            notes.push(AROUND.to_string());
            if let Some(note) = left.left_out().or(right.left_out()) {
                notes.push(note);
            }
        }
        // Two beginnings that are cut say nothing of how many follow.
        if let Some((what, part, x, y)) = lengths
            && (left.cut || right.cut)
        {
            notes.push(format!(
                "{} differ in length: {what} of {x} {part}{} against one of {y}",
                if way.is_empty() {
                    "the types"
                } else {
                    "at that place they"
                },
                if x == 1 { "" } else { "s" },
            ));
        }
        (left.text, right.text, notes)
    }

    /// The type at the end of a way into a type.
    fn place<'t>(&'t self, ty: &'t Ty, way: &[u32]) -> &'t Ty {
        let mut ty = self.head(ty);
        for at in way {
            match Infer::inside(ty).nth(*at as usize) {
                Some(inner) => ty = self.head(inner),
                None => break,
            }
        }
        ty
    }

    /// For two types that differ in how many types they have inside them
    /// and in nothing above that: what they are, what is counted, and the
    /// two numbers.
    fn lengths(a: &Ty, b: &Ty) -> Option<(&'static str, &'static str, usize, usize)> {
        match (a, b) {
            (Ty::Tuple(xs), Ty::Tuple(ys)) if xs.len() != ys.len() => {
                Some(("a tuple", "element", xs.len(), ys.len()))
            }
            (Ty::Fn(xs, _), Ty::Fn(ys, _)) if xs.len() != ys.len() => {
                Some(("a function", "parameter", xs.len(), ys.len()))
            }
            _ => None,
        }
    }

    /// The types inside a type, in the order they are written.
    fn inside(ty: &Ty) -> impl Iterator<Item = &Ty> {
        let (list, last): (&[Ty], Option<&Ty>) = match ty {
            Ty::List(t) => (&[], Some(t)),
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => (ts, None),
            Ty::Fn(ps, r) => (ps, Some(r)),
            _ => (&[], None),
        };
        list.iter().chain(last)
    }

    /// The way to the first unknown of a type that is no larger than a
    /// type may be.
    pub fn first_open(&self, ty: &Ty) -> Option<Vec<u32>> {
        fn go(inf: &Infer, ty: &Ty, way: &mut Vec<u32>) -> bool {
            let ty = inf.head(ty);
            if matches!(ty, Ty::Var(_)) {
                return true;
            }
            for (i, t) in Infer::inside(ty).enumerate() {
                way.push(i as u32);
                if go(inf, t, way) {
                    return true;
                }
                way.pop();
            }
            false
        }
        let mut way = Vec::new();
        go(self, ty, &mut way).then_some(way)
    }

    /// A type as it is written on the way to one place inside it, with
    /// `...` for the types beside the way, and at the place its beginning:
    /// all of it if that is short.
    ///
    /// The text has a length that does not depend on the type. The way can
    /// be as long as a type has parts, and each level of it is some
    /// characters, so of a long way only the end is written, the levels
    /// next to the place that take no more than [`WAY`] characters, after
    /// a `...` for the levels above them ([`Around::left_out`] says how
    /// many those are).
    pub fn around(&self, ty: &Ty, way: &[u32]) -> Around {
        let mut ty = self.head(ty);
        // What is written before and after the type inside, level by
        // level. Not by recursion: the way can be ten thousand levels.
        let mut levels: Vec<(String, String)> = Vec::new();
        for &at in way {
            let at = at as usize;
            // `...` for the types before and after one of a list.
            let before = if at > 0 { "..., " } else { "" };
            let after = |n: usize| if at + 1 < n { ", ..." } else { "" };
            let (open, close, inner) = match ty {
                Ty::List(t) => ("List[".to_string(), "]".to_string(), &**t),
                Ty::Tuple(ts) if at < ts.len() => (
                    format!("({before}"),
                    format!("{})", after(ts.len())),
                    &ts[at],
                ),
                Ty::Fn(ps, r) if at < ps.len() => {
                    let result = match self.head(r) {
                        Ty::Unit => "",
                        _ => " -> ...",
                    };
                    let close = format!("{}){result}", after(ps.len()));
                    (format!("fn({before}"), close, &ps[at])
                }
                // The way leads to the result of a function.
                Ty::Fn(ps, r) => {
                    let params = if ps.is_empty() { "" } else { "..." };
                    (format!("fn({params}) -> "), String::new(), &**r)
                }
                Ty::Adt(_, name, ts) if &**name == "Option" && ts.len() == 1 => {
                    match self.head(&ts[0]) {
                        Ty::Fn(..) => ("(".to_string(), ")?".to_string(), &ts[0]),
                        _ => (String::new(), "?".to_string(), &ts[0]),
                    }
                }
                Ty::Adt(_, name, ts) if at < ts.len() => (
                    format!("{name}[{before}"),
                    format!("{}]", after(ts.len())),
                    &ts[at],
                ),
                // Nothing else has types inside it.
                _ => break,
            };
            levels.push((open, close));
            ty = self.head(inner);
        }
        // At the top a type is shown as anywhere else. Inside, where the
        // two differ in what they are, the beginning tells them apart.
        let whole = if levels.is_empty() { FULL } else { SHOWN };
        let (place, cut) = self.beginning(ty, whole);
        let (mut kept, mut used) = (0, 0);
        for (open, close) in levels.iter().rev() {
            used += open.chars().count() + close.chars().count();
            if used > WAY {
                break;
            }
            kept += 1;
        }
        let left_out = levels.len() - kept;
        let mut text = String::new();
        if left_out > 0 {
            text.push_str("... ");
        }
        for (open, _) in &levels[left_out..] {
            text.push_str(open);
        }
        text.push_str(&place);
        for (_, close) in levels[left_out..].iter().rev() {
            text.push_str(close);
        }
        Around {
            text,
            depth: levels.len(),
            left_out,
            cut,
        }
    }

    /// A type with every bound variable replaced, if it is no larger than
    /// a type may be, and the beginning of it otherwise: as much as
    /// [`Infer::text`] shows of such a type, with `Ty::Error` for the rest.
    pub fn shown(&self, ty: &Ty) -> Ty {
        if self.is_too_large(ty) {
            self.start(ty, &mut { SHOWN })
        } else {
            self.zonk(ty)
        }
    }

    /// The first `left` parts of a type in the order they are written,
    /// and `Ty::Error` for each of the others. An option is not counted:
    /// it is written after what it holds. Every other part has at least a
    /// character before the parts that follow it, so the text of the
    /// result is that of the whole type for `left` characters.
    fn start(&self, ty: &Ty, left: &mut usize) -> Ty {
        let ty = self.head(ty);
        if !matches!(ty, Ty::Adt(_, name, ts) if &**name == "Option" && ts.len() == 1) {
            if *left == 0 {
                return Ty::Error;
            }
            *left -= 1;
        }
        match ty {
            Ty::List(t) => Ty::List(Box::new(self.start(t, left))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| self.start(t, left)).collect()),
            Ty::Fn(ps, r) => Ty::Fn(
                ps.iter().map(|t| self.start(t, left)).collect(),
                Box::new(self.start(r, left)),
            ),
            Ty::Adt(id, name, ts) => Ty::Adt(
                *id,
                name.clone(),
                ts.iter().map(|t| self.start(t, left)).collect(),
            ),
            _ => ty.clone(),
        }
    }

    /// The numbers of parts of the types that stand for type parameters,
    /// each counted no further than the limit; nothing if each is one part,
    /// which leaves a declared type the size it has.
    pub fn sizes(&self, args: &[Ty]) -> Vec<usize> {
        let one = |t: &Ty| match t {
            Ty::Var(v) => self.vars[*v as usize].is_none(),
            _ => super::large::is_leaf(t),
        };
        if args.iter().all(one) {
            return Vec::new();
        }
        args.iter()
            .map(|t| {
                let (mut n, mut open) = (0, Vec::new());
                self.count(t, MAX_PARTS, &mut n, &mut open);
                n
            })
            .collect()
    }

    /// Whether `ty` would have more parts than a type may have with types
    /// of `sizes` parts for its type parameters ([`Infer::sizes`]).
    pub fn is_wide(ty: &Ty, sizes: &[usize]) -> bool {
        let mut n = 0;
        !sizes.is_empty() && {
            parts_with(ty, sizes, MAX_PARTS, &mut n);
            n > MAX_PARTS
        }
    }

    /// What to put for the type parameters of the declared types `into`
    /// (`Ty::subst`), given the types `args` that stand for them. Those
    /// types themselves, unless one of the results would have more parts
    /// than a type may have: then it is unknowns that stand for them, so
    /// that the result is as small to hold as the declared type, and is
    /// found too large where it is used.
    pub fn held<'t>(
        &mut self,
        args: &[Ty],
        into: impl IntoIterator<Item = &'t Ty>,
    ) -> Option<Vec<Ty>> {
        let sizes = self.sizes(args);
        if !into.into_iter().any(|ty| Infer::is_wide(ty, &sizes)) {
            return None;
        }
        Some(
            args.iter()
                .map(|arg| {
                    let var = self.fresh();
                    self.unify(&var, arg);
                    var
                })
                .collect(),
        )
    }

    pub fn has_unbound(&self, ty: &Ty) -> bool {
        let mut out = Vec::new();
        self.unbound(ty, &mut out);
        !out.is_empty()
    }

    pub fn bind(&mut self, var: u32, ty: Ty) {
        self.vars[var as usize] = Some(Rc::new(ty));
        self.trail.push(var);
    }

    /// Makes every unknown that is bound to an unknown that is bound stand
    /// for what that one stands for, once the body is checked and nothing
    /// is undone any more. Ten thousand unknowns that were each bound to
    /// the next are otherwise gone through, to the last, for every place
    /// that one of them is in when the types are written out.
    pub fn shorten(&mut self) {
        // One that was bound later is done first, and an unknown is bound
        // only to unknowns that were not bound then: one step for each.
        for i in (0..self.trail.len()).rev() {
            let x = self.trail[i] as usize;
            if let Some(Ty::Var(y)) = self.vars[x].as_deref()
                && let Some(end) = &self.vars[*y as usize]
            {
                self.vars[x] = Some(end.clone());
            }
        }
    }

    /// Whether `Ty::Error` is among the first parts of a type, as many of
    /// them as are counted for a message.
    fn is_broken(&self, ty: &Ty, left: &mut usize) -> bool {
        if *left == 0 {
            return false;
        }
        *left -= 1;
        match ty {
            Ty::Error => true,
            Ty::Var(v) => match &self.vars[*v as usize] {
                Some(bound) => self.is_broken(bound, left),
                None => false,
            },
            Ty::List(t) => self.is_broken(t, left),
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => ts.iter().any(|t| self.is_broken(t, left)),
            Ty::Fn(ps, r) => ps.iter().any(|t| self.is_broken(t, left)) || self.is_broken(r, left),
            _ => false,
        }
    }

    /// Adds the parts of `ty` to `n`, with what its bound unknowns stand
    /// for in their place, and its unbound unknowns to `open` (one may be
    /// added more than once). Nothing more is counted once `n` is above
    /// `most`, so `open` is complete only if `n` is not.
    fn count(&self, ty: &Ty, most: usize, n: &mut usize, open: &mut Vec<u32>) {
        if *n > most {
            return;
        }
        match ty {
            Ty::Var(v) => match &self.vars[*v as usize] {
                Some(bound) => self.count(bound, most, n, open),
                None => {
                    *n += 1;
                    open.push(*v);
                }
            },
            Ty::List(t) => {
                *n += 1;
                self.count(t, most, n, open);
            }
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => {
                *n += 1;
                for t in ts {
                    self.count(t, most, n, open);
                }
            }
            Ty::Fn(ps, r) => {
                *n += 1;
                for t in ps {
                    self.count(t, most, n, open);
                }
                self.count(r, most, n, open);
            }
            _ => *n += 1,
        }
    }

    /// The number of parts of a type (SPEC 16), or some number above
    /// [`MAX_PARTS`] if it has more than that, and its unbound unknowns,
    /// each with the number of times it is in the type, if it has not.
    pub fn measure(&self, ty: &Ty) -> (usize, Vec<(u32, u32)>) {
        let (mut n, mut found) = (0, Vec::new());
        self.count(ty, MAX_PARTS, &mut n, &mut found);
        if found.is_empty() {
            return (n, Vec::new());
        }
        found.sort_unstable();
        let mut open: Vec<(u32, u32)> = Vec::new();
        for v in found {
            match open.last_mut() {
                Some((last, times)) if *last == v => *times += 1,
                _ => open.push((v, 1)),
            }
        }
        (n, open)
    }

    /// Whether a type has more than [`MAX_PARTS`] parts.
    pub fn is_too_large(&self, ty: &Ty) -> bool {
        let (mut n, mut open) = (0, Vec::new());
        self.count(ty, MAX_PARTS, &mut n, &mut open);
        n > MAX_PARTS
    }

    /// Keeps the type of a place of the program within the limit from here
    /// on: if binding one of its unknowns makes it too large, the unknown
    /// is given up and `place` is reported. `parts` and `open` are what
    /// [`Infer::measure`] says of the type now.
    pub fn watch(&mut self, ty: Ty, parts: usize, open: &[(u32, u32)], place: u32) {
        let id = self.watched.len() as u32;
        self.watched.push(Watched {
            ty,
            place: Some(place),
            parts,
        });
        for (v, times) in open {
            self.held_by[*v as usize].own.push((id, *times));
        }
    }

    /// What grew past the limit since this was last asked.
    pub fn take_too_large(&mut self) -> Vec<TooLarge> {
        std::mem::take(&mut self.too_large)
    }

    #[inline]
    pub fn has_too_large(&self) -> bool {
        !self.too_large.is_empty()
    }

    /// Follows bound variables at the top of the type, without copying.
    pub fn head<'t>(&'t self, ty: &'t Ty) -> &'t Ty {
        let mut t = ty;
        while let Ty::Var(v) = t {
            match &self.vars[*v as usize] {
                Some(bound) => t = bound,
                None => break,
            }
        }
        t
    }

    /// What the bound variables at the top of the type lead to, if there
    /// are any: the last binding on the way.
    fn bound(&self, ty: &Ty) -> Option<Rc<Ty>> {
        let mut last = None;
        let mut t = ty;
        while let Ty::Var(v) = t {
            match &self.vars[*v as usize] {
                Some(bound) => {
                    last = Some(bound);
                    t = bound;
                }
                None => break,
            }
        }
        last.cloned()
    }

    /// Whether what is known of a type is that it was given up for being
    /// too large, or for being part of what was (SPEC 16). Nothing is to be
    /// worked out from such a type, and nothing said about what is not
    /// known because of it.
    #[inline]
    pub fn gave_up(&self, ty: &Ty) -> bool {
        if self.given_up.is_empty() {
            return false;
        }
        let mut t = ty;
        while let Ty::Var(v) = t {
            if self.given_up.contains(v) {
                return true;
            }
            match &self.vars[*v as usize] {
                Some(bound) => t = bound,
                None => break,
            }
        }
        false
    }

    /// How large a type that is too large is. The work is bounded whatever
    /// the type: the count stops, and the shape is given up, at fixed sizes.
    pub fn size(&self, ty: &Ty) -> Size {
        let (mut parts, mut open) = (0, Vec::new());
        self.count(ty, MOST_COUNTED, &mut parts, &mut open);
        if self.is_broken(ty, &mut (MOST_COUNTED + 1)) {
            return Size {
                parts,
                shape: None,
                broken: true,
            };
        }
        let mut text = String::new();
        let mut letters: Vec<(Ty, usize)> = Vec::new();
        let mut left = 24;
        let shape = if self.shape(ty, &mut text, &mut letters, &mut left)
            && !letters.is_empty()
            && text.chars().count() <= 80
        {
            let mut stands = String::new();
            for (i, (_, n)) in letters.iter().enumerate() {
                let letter = (b'A' + i as u8) as char;
                stands.push_str(match i {
                    0 => "",
                    _ if i + 1 == letters.len() => " and ",
                    _ => ", ",
                });
                stands.push_str(&if i == 0 {
                    format!("`{letter}` stands for a type of {n} parts")
                } else {
                    format!("`{letter}` for one of {n}")
                });
            }
            Some(format!("`{text}`, where {stands}"))
        } else {
            None
        };
        Size {
            parts,
            shape,
            broken: false,
        }
    }

    /// Writes `ty` as [`Ty`] is displayed, down to the types that are
    /// within the limit: each of those is a letter, the same letter for
    /// the same type, unless it is small enough to be written out. False
    /// if this does not come to an end soon.
    fn shape(
        &self,
        ty: &Ty,
        out: &mut String,
        letters: &mut Vec<(Ty, usize)>,
        left: &mut usize,
    ) -> bool {
        let ty = self.head(ty);
        let (mut n, mut open) = (0, Vec::new());
        self.count(ty, MAX_PARTS, &mut n, &mut open);
        if n <= 4 {
            out.push_str(&self.zonk(ty).to_string());
            return true;
        }
        if n <= MAX_PARTS {
            let whole = self.zonk(ty);
            let at = match letters.iter().position(|(t, _)| *t == whole) {
                Some(at) => at,
                None if letters.len() == 4 => return false,
                None => {
                    letters.push((whole, n));
                    letters.len() - 1
                }
            };
            out.push((b'A' + at as u8) as char);
            return true;
        }
        if *left == 0 {
            return false;
        }
        *left -= 1;
        let mut list = |ts: &[Ty], out: &mut String, left: &mut usize| {
            ts.len() <= 12
                && ts.iter().enumerate().all(|(i, t)| {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.shape(t, out, letters, left)
                })
        };
        match ty {
            Ty::List(t) => {
                out.push_str("List[");
                let done = list(std::slice::from_ref(&**t), out, left);
                out.push(']');
                done
            }
            Ty::Tuple(ts) => {
                out.push('(');
                let done = list(ts, out, left);
                out.push(')');
                done
            }
            Ty::Fn(ps, r) => {
                out.push_str("fn(");
                // The result is written also where it is `()` and a type
                // is written without it: it is a part, and the parts are
                // what is told here.
                let done = list(ps, out, left);
                out.push_str(") -> ");
                done && list(std::slice::from_ref(&**r), out, left)
            }
            Ty::Adt(_, name, ts) if &**name == "Option" && ts.len() == 1 => {
                let is_fn = matches!(self.head(&ts[0]), Ty::Fn(..));
                if is_fn {
                    out.push('(');
                }
                let done = list(ts, out, left);
                out.push_str(if is_fn { ")?" } else { "?" });
                done
            }
            Ty::Adt(_, name, ts) => {
                out.push_str(name);
                out.push('[');
                let done = list(ts, out, left);
                out.push(']');
                done
            }
            // Nothing else has parts inside it.
            _ => false,
        }
    }

    /// Makes two types equal if that is possible. On failure nothing changes.
    pub fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let before = self.begin();
        if self.unify_inner(a, b, &mut ()) {
            true
        } else {
            self.undo_to(before);
            false
        }
    }

    /// The state that a unification goes back to if it fails: how long
    /// the lists were of what was bound, reported, given up and excused.
    fn begin(&mut self) -> [usize; 4] {
        self.undo.watched = self.watched.len();
        self.undo.grown.clear();
        self.undo.added.clear();
        [
            self.trail.len(),
            self.too_large.len(),
            self.gave_up.len(),
            self.excusing.len(),
        ]
    }

    /// Takes back all that the unification did that began with these
    /// numbers ([`Infer::begin`]).
    fn undo_to(&mut self, [mark, reported, gave_up, excused]: [usize; 4]) {
        for var in self.trail.drain(mark..) {
            self.vars[var as usize] = None;
        }
        self.forget(self.undo.watched, 0, 0);
        self.too_large.truncate(reported);
        for var in self.gave_up.drain(gave_up..) {
            self.given_up.remove(&var);
        }
        for var in self.excusing.drain(excused..) {
            self.excused.remove(&var);
        }
    }

    /// Takes back what was added to the watched types since `watched` had
    /// the length `watched` and the lists of `undo` the lengths `grown`
    /// and `added`.
    fn forget(&mut self, watched: usize, grown: usize, added: usize) {
        for (id, by) in self.undo.grown.drain(grown..) {
            self.watched[id as usize].parts -= by;
        }
        // Each list loses as many entries as it got, the last ones.
        for entry in self.undo.added.drain(added..) {
            match entry {
                Added::Own(v) => self.held_by[v as usize].own.pop(),
                Added::Joined(v) => self.held_by[v as usize].joined.pop(),
            };
        }
        self.watched.truncate(watched);
    }

    /// Notes that `ty` is too large, for the checker to report. A type
    /// with something in it that was reported is not reported again.
    fn give_up(&mut self, place: Option<u32>, ty: &Ty) {
        let size = self.size(ty);
        if !size.broken {
            self.too_large.push(TooLarge { place, size });
        }
    }

    /// Gives up the unknown `x`, which would have stood for `other` and
    /// cannot for the size of a type, and the unknowns of `other` with it:
    /// they were to be known through `x`, or `x` through them, and what is
    /// made of a type that was reported is not reported as well (SPEC 16).
    fn lose(&mut self, x: u32, other: &Ty) {
        if self.vars[x as usize].is_none() {
            self.trail.push(x);
        }
        self.vars[x as usize] = Some(Rc::new(Ty::Error));
        if self.given_up.insert(x) {
            self.gave_up.push(x);
        }
        self.lose_all(other);
    }

    /// Gives up every unknown of a type, which was to be known through a
    /// type that was given up for its size. (Outside of a unification this
    /// is not undone.)
    pub fn lose_all(&mut self, ty: &Ty) {
        for v in self.open_in(ty) {
            self.bind(v, Ty::Error);
            if self.given_up.insert(v) {
                self.gave_up.push(v);
            }
        }
    }

    /// Notes the unknowns of a type that is refused for its size: the
    /// place has no type now, so they are not found out through it, and
    /// what is not known for that is not said to be a type that cannot be
    /// told (SPEC 16). They are not given up: another type that they are
    /// parts of is measured and reported as it would have been, and they
    /// are known if something else says what they are.
    pub fn excuse(&mut self, ty: &Ty) {
        for v in self.open_in(ty) {
            if self.excused.insert(v) {
                self.excusing.push(v);
            }
        }
    }

    /// Whether these unknowns, all of them, were parts of types that were
    /// refused for their size ([`Infer::excuse`]).
    pub fn excused(&self, open: &[u32]) -> bool {
        !open.is_empty()
            && !self.excused.is_empty()
            && open.iter().all(|v| self.excused.contains(v))
    }

    /// A type meets one that has had its message, in a unification. If
    /// that one was given up for its size, the unknowns of the type are
    /// too: thirty calls inside each other, each with a result twice the
    /// size, are too large at the twelfth, and without this would be again
    /// at the twenty-fourth. Otherwise the meeting settles an unknown, so
    /// that what depends on it is not reported a second time, and of a
    /// type with unknowns inside it, those are excused: `[]` that is given
    /// to a variable whose written type had an error has elements that
    /// nothing else may tell, and the error is the one that was reported.
    fn meet_error(&mut self, other: &Ty, given_up: bool) {
        if given_up {
            self.lose_all(other);
        } else if let Ty::Var(x) = other {
            self.bind(*x, Ty::Error);
        } else {
            self.excuse(other);
        }
    }

    /// The watched types that the unknown `x` is in, its own and those of
    /// the unknowns that were bound to it, in the order in which they came
    /// to it: what `own` would be if each of those unknowns had handed its
    /// list over when it was bound.
    fn holders(&self, x: u32) -> Vec<(u32, u32)> {
        let mut all = Vec::new();
        // An unknown, and how much of its two lists is done. Not by
        // recursion: a thousand unknowns can be bound each to the next.
        let mut todo: Vec<(u32, usize, usize)> = vec![(x, 0, 0)];
        while let Some((v, own_done, joined_done)) = todo.last_mut() {
            let lists = &self.held_by[*v as usize];
            let next = lists.joined.get(*joined_done);
            let until = next.map_or(lists.own.len(), |(at, _)| *at as usize);
            all.extend_from_slice(&lists.own[*own_done..until]);
            *own_done = until;
            match next {
                Some((_, joined)) => {
                    *joined_done += 1;
                    todo.push((*joined, 0, 0));
                }
                None => {
                    todo.pop();
                }
            }
        }
        all
    }

    /// Binds the unknown `x` to `other` in the course of unification. False
    /// if `x` occurs in `other`: no type is a part of itself.
    fn solve(&mut self, x: u32, other: &Ty) -> bool {
        let (parts, open) = self.measure(other);
        if parts > MAX_PARTS {
            // `x` would stand for a type that is too large. (Whether `x`
            // occurs in it has not been looked at to the end; it is an
            // error either way.)
            self.give_up(None, other);
            self.lose(x, other);
            return true;
        }
        if open.binary_search_by_key(&x, |(v, _)| *v).is_ok() {
            return false;
        }
        self.bind(x, other.clone());
        if parts == 1 && open.is_empty() {
            // Nothing has grown, and nothing can grow through `x`.
            return true;
        }
        if let (Ty::Var(y), 1) = (other, parts) {
            // `x` is the unknown `y` from now on. No type has grown, so
            // none is looked at: the types that `x` is in are those of `y`
            // as well, which is noted with `y` in one step.
            let own = &self.held_by[x as usize];
            if !own.own.is_empty() || !own.joined.is_empty() {
                let lists = &mut self.held_by[*y as usize];
                lists.joined.push((lists.own.len() as u32, x));
                self.undo.added.push(Added::Joined(*y));
            }
            // What `x` stands for grows when `y` is bound.
            self.watch_unknown(x, parts, &open);
            return true;
        }
        let before = (
            self.watched.len(),
            self.undo.grown.len(),
            self.undo.added.len(),
        );
        // The types that `x` is in grow by what it stands for, and its
        // unknowns are theirs from now on. The lists stay with `x`, since
        // the binding may be undone.
        let joined = match self.held_by[x as usize].joined.is_empty() {
            true => None,
            false => Some(self.holders(x)),
        };
        let own = std::mem::take(&mut self.held_by[x as usize].own);
        let holders = joined.as_deref().unwrap_or(&own);
        let mut too_large = None;
        for &(id, times) in holders {
            let by = (parts - 1) * times as usize;
            if by > 0 {
                let holder = &mut self.watched[id as usize];
                holder.parts += by;
                self.undo.grown.push((id, by));
                if holder.parts > MAX_PARTS {
                    // A place of the program says more than what an
                    // unknown stands for, if both are too large now.
                    if too_large.is_none() || holder.place.is_some() {
                        too_large = Some(id);
                    }
                    if holder.place.is_some() {
                        break;
                    }
                    continue;
                }
            }
            for &(v, in_other) in &open {
                self.held_by[v as usize].own.push((id, times * in_other));
                self.undo.added.push(Added::Own(v));
            }
        }
        self.held_by[x as usize].own = own;
        if let Some(id) = too_large {
            // `x` is given up, and the types it is in are as they were.
            let holder = &self.watched[id as usize];
            let (ty, place) = (holder.ty.clone(), holder.place);
            self.give_up(place, &ty);
            self.forget(before.0, before.1, before.2);
            self.lose(x, other);
            // What else is not known in the type that is refused is no
            // longer found out through it.
            self.excuse(&ty);
            return true;
        }
        // What `x` stands for grows when an unknown in it is bound.
        if !open.is_empty() {
            self.watch_unknown(x, parts, &open);
        }
        true
    }

    /// Watches what the unknown `x` was bound to, a type of `parts` parts
    /// with the unknowns `open` in it.
    fn watch_unknown(&mut self, x: u32, parts: usize, open: &[(u32, u32)]) {
        let id = self.watched.len() as u32;
        self.watched.push(Watched {
            ty: Ty::Var(x),
            place: None,
            parts,
        });
        for &(v, times) in open {
            self.held_by[v as usize].own.push((id, times));
            self.undo.added.push(Added::Own(v));
        }
    }

    /// Unifies two types that are the type number `at` inside the types
    /// that `way` leads to.
    #[inline]
    fn unify_at<W: Way>(&mut self, x: &Ty, y: &Ty, at: usize, way: &mut W) -> bool {
        way.down(at);
        let same = self.unify_inner(x, y, way);
        if same {
            // Otherwise the way stays where it is: this is the place.
            way.up();
        }
        same
    }

    #[inline]
    fn unify_all<W: Way>(&mut self, xs: &[Ty], ys: &[Ty], way: &mut W) -> bool {
        (xs.iter().zip(ys).enumerate()).all(|(i, (x, y))| self.unify_at(x, y, i, way))
    }

    /// `way` is the way to the two types from those that the unification
    /// began with, and where this is false, to the place where they
    /// cannot be the same: the types inside a type are numbered as
    /// [`Infer::inside`] has them.
    fn unify_inner<W: Way>(&mut self, a: &Ty, b: &Ty, way: &mut W) -> bool {
        // What a bound unknown stands for is held here by its count, not
        // copied: it is gone through while other unknowns are bound, and
        // a copy at every level of a type is the type many times over.
        let (bound_a, bound_b) = (self.bound(a), self.bound(b));
        if let (Some(a), Some(b)) = (&bound_a, &bound_b)
            && Rc::ptr_eq(a, b)
        {
            return true;
        }
        let (given_up_a, given_up_b) = (self.gave_up(a), self.gave_up(b));
        let a = bound_a.as_deref().unwrap_or(a);
        let b = bound_b.as_deref().unwrap_or(b);
        match (a, b) {
            (Ty::Error, Ty::Error) => true,
            (Ty::Error, other) => {
                self.meet_error(other, given_up_a);
                true
            }
            (other, Ty::Error) => {
                self.meet_error(other, given_up_b);
                true
            }
            (Ty::Var(x), Ty::Var(y)) if x == y => true,
            (Ty::Var(x), other) | (other, Ty::Var(x)) => self.solve(*x, other),
            (Ty::Int, Ty::Int)
            | (Ty::Float, Ty::Float)
            | (Ty::Bool, Ty::Bool)
            | (Ty::Str, Ty::Str)
            | (Ty::Unit, Ty::Unit)
            | (Ty::Never, Ty::Never) => true,
            (Ty::Param(x, _), Ty::Param(y, _)) => x == y,
            (Ty::List(x), Ty::List(y)) => self.unify_at(x, y, 0, way),
            (Ty::Tuple(xs), Ty::Tuple(ys)) => xs.len() == ys.len() && self.unify_all(xs, ys, way),
            (Ty::Fn(xs, xr), Ty::Fn(ys, yr)) => {
                xs.len() == ys.len()
                    && self.unify_all(xs, ys, way)
                    && self.unify_at(xr, yr, xs.len(), way)
            }
            (Ty::Adt(x, _, xs), Ty::Adt(y, _, ys)) => {
                x == y && xs.len() == ys.len() && self.unify_all(xs, ys, way)
            }
            _ => false,
        }
    }
}

/// Adds to `n` the number of parts that `ty` has with types of `sizes`
/// parts for its type parameters, counting no further once `n` is above
/// `most`.
pub fn parts_with(ty: &Ty, sizes: &[usize], most: usize, n: &mut usize) {
    if *n > most {
        return;
    }
    match ty {
        Ty::Param(p, _) => *n += sizes.get(*p as usize).copied().unwrap_or(1),
        Ty::List(t) => {
            *n += 1;
            parts_with(t, sizes, most, n);
        }
        Ty::Tuple(ts) | Ty::Adt(_, _, ts) => {
            *n += 1;
            for t in ts {
                parts_with(t, sizes, most, n);
            }
        }
        Ty::Fn(ps, r) => {
            *n += 1;
            for t in ps {
                parts_with(t, sizes, most, n);
            }
            parts_with(r, sizes, most, n);
        }
        _ => *n += 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::AdtId;

    fn adt(name: &str, args: Vec<Ty>) -> Ty {
        Ty::Adt(AdtId(0), name.into(), args)
    }

    /// Types of every kind around `inner`, an option outermost.
    fn around(inner: Ty, i: usize) -> Ty {
        let pair = Ty::Tuple(vec![Ty::Int, inner.clone()]);
        let wrapped = match i % 6 {
            0 => Ty::List(Box::new(inner)),
            1 => pair,
            2 => Ty::Fn(vec![Ty::Str, inner], Box::new(Ty::Unit)),
            3 => Ty::Fn(Vec::new(), Box::new(inner)),
            4 => adt("Result", vec![inner, Ty::Str]),
            _ => adt("Option", vec![adt("Option", vec![inner])]),
        };
        adt("Option", vec![wrapped])
    }

    /// What a message shows of a type is what the type is written as, and
    /// of a type that is too large to write out, the beginning of that.
    #[test]
    fn the_text_of_a_type_is_the_beginning_of_what_it_is_written_as() {
        let mut inf = Infer::default();
        // The same type twice: as it is, and with an unknown that is
        // bound at every level.
        let (mut plain, mut ty) = (Ty::Bool, Ty::Bool);
        let mut cuts = 0;
        for i in 0..200 {
            plain = around(plain, i);
            ty = around(ty, i);
            let whole = plain.to_string();
            // In full up to a length, and the beginning from there on.
            let shown = if whole.chars().count() <= FULL {
                whole.clone()
            } else {
                cuts += 1;
                // The first characters, but for those of a name that
                // would not be whole.
                let shown = clip(whole.clone(), SHOWN);
                let kept = shown.strip_suffix("...").expect("a cut");
                let name = |c: char| c.is_alphanumeric() || c == '_';
                assert!(whole.starts_with(kept), "{shown}\n{whole}");
                assert!((SHOWN - 6..=SHOWN).contains(&kept.chars().count()));
                let last = kept.chars().last().expect("a character");
                let next = whole[kept.len()..].chars().next().expect("a cut");
                assert!(!(name(last) && name(next)), "{shown}\n{whole}");
                shown
            };
            assert_eq!(inf.text(&plain), shown);
            assert_eq!(inf.text(&ty), shown);
            // Cut by parts instead of by the whole text.
            let start = inf.start(&ty, &mut { SHOWN }).to_string();
            let cut: String = whole.chars().take(SHOWN).collect();
            assert!(start.starts_with(&cut), "{start}\n{whole}");
            let var = inf.fresh();
            assert!(inf.unify(&var, &ty));
            ty = var;
        }
        assert!((50..150).contains(&cuts), "{cuts}");
        // Each step doubles: 2^31 parts in the end, and nothing here goes
        // through them. Unification would not bind an unknown to such a
        // type; what is expected of an argument can be one all the same.
        let mut inf = Infer::default();
        let unknown = inf.fresh();
        let mut ty = Ty::Tuple(vec![Ty::Int, unknown]);
        for _ in 0..29 {
            let Ty::Var(var) = inf.fresh() else {
                unreachable!()
            };
            inf.bind(var, ty);
            ty = Ty::Tuple(vec![Ty::Var(var), Ty::Var(var)]);
        }
        assert!(inf.is_too_large(&ty));
        let text = inf.text(&ty);
        assert!(text.starts_with("((((((((((((((((((((((((((((((Int, _), (Int, _)), "));
        assert_eq!(text.chars().count(), SHOWN + 3);
        assert_eq!(inf.open_in(&ty), vec![0]);
        assert_eq!(
            inf.size(&ty).label(),
            "more than 1000000 parts, and a type may have 10000"
        );
    }

    /// The parts of a watched type are kept as its unknowns are bound, and
    /// taken back when a unification fails.
    #[test]
    fn the_parts_of_a_watched_type_follow_its_unknowns() {
        let mut inf = Infer::default();
        let (a, b) = (inf.fresh(), inf.fresh());
        let watched = Ty::Tuple(vec![a.clone(), a.clone(), b.clone()]);
        let (parts, open) = inf.measure(&watched);
        assert_eq!((parts, open.clone()), (4, vec![(0, 2), (1, 1)]));
        inf.watch(watched.clone(), parts, &open, 7);
        let parts_now = |inf: &Infer| inf.watched[0].parts;

        // `a` is a pair of `b`: two more parts for each of the two.
        assert!(inf.unify(&a, &Ty::Tuple(vec![b.clone(), b.clone()])));
        assert_eq!(parts_now(&inf), 8);
        assert_eq!(inf.measure(&watched).0, 8);

        // A unification that binds `b` and then fails leaves nothing.
        let wide = Ty::Tuple(vec![Ty::Int; 100]);
        let left = Ty::Tuple(vec![b.clone(), Ty::Int]);
        let right = Ty::Tuple(vec![wide.clone(), Ty::Str]);
        assert!(!inf.unify(&left, &right));
        assert_eq!(parts_now(&inf), 8);
        assert_eq!(inf.measure(&watched).0, 8);

        // `b` is in the type five times.
        assert!(inf.unify(&b, &wide));
        assert_eq!(parts_now(&inf), 3 + 5 * 101);
        assert_eq!(inf.measure(&watched).0, 3 + 5 * 101);
        assert!(!inf.has_too_large());

        // One that makes the type too large is given up, and the type is
        // as it was before.
        let mut inf = Infer::default();
        let (a, b) = (inf.fresh(), inf.fresh());
        let watched = Ty::Tuple(vec![a.clone(), a.clone(), b.clone()]);
        let (parts, open) = inf.measure(&watched);
        inf.watch(watched.clone(), parts, &open, 7);
        let large = Ty::Tuple(vec![Ty::Int; MAX_PARTS / 2]);
        assert!(inf.unify(&a, &large));
        let found = inf.take_too_large();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].place, Some(7));
        assert_eq!(found[0].size.parts, 2 + 2 * (MAX_PARTS / 2 + 1));
        assert_eq!(inf.shallow(&a), Ty::Error);
        assert_eq!(inf.watched[0].parts, 4);
    }

    /// The number of entries in the lists that the unknowns and the watched
    /// types have: what a body costs in memory beyond its types.
    fn entries(inf: &Infer) -> usize {
        let lists = inf.held_by.iter();
        inf.watched.len() + lists.map(|h| h.own.len() + h.joined.len()).sum::<usize>()
    }

    /// Everything that a failed unification must leave as it was. What an
    /// unknown is bound to is the same if it is at the same place.
    fn state(inf: &Infer) -> String {
        let vars: Vec<String> = (inf.vars.iter().zip(&inf.held_by))
            .map(|(bound, lists)| {
                let bound = bound.as_ref().map(Rc::as_ptr);
                format!("{bound:?} {:?} {:?}", lists.own, lists.joined)
            })
            .collect();
        let watched: Vec<usize> = inf.watched.iter().map(|w| w.parts).collect();
        let mut given_up: Vec<&u32> = inf.given_up.iter().collect();
        given_up.sort();
        let mut excused: Vec<&u32> = inf.excused.iter().collect();
        excused.sort();
        format!(
            "{vars:?} {watched:?} {:?} {given_up:?} {:?} {excused:?} {:?} {}",
            inf.trail,
            inf.gave_up,
            inf.excusing,
            inf.too_large.len()
        )
    }

    /// What is kept about the watched types is what going through them
    /// finds: the parts of each, and for each unknown that is not bound
    /// the times it is in each.
    fn recount(inf: &Infer) {
        let mut times: Vec<Vec<(u32, u32)>> = vec![Vec::new(); inf.vars.len()];
        for (id, watched) in inf.watched.iter().enumerate() {
            let (mut parts, mut open) = (0, Vec::new());
            inf.count(&watched.ty, usize::MAX, &mut parts, &mut open);
            assert_eq!(watched.parts, parts, "the parts of {id}");
            assert!(parts <= MAX_PARTS);
            open.sort_unstable();
            for v in open {
                match times[v as usize].last_mut() {
                    Some((last, n)) if *last == id as u32 => *n += 1,
                    _ => times[v as usize].push((id as u32, 1)),
                }
            }
        }
        for (v, bound) in inf.vars.iter().enumerate() {
            if bound.is_some() {
                continue;
            }
            // A type may be in the list more than once.
            let mut kept: Vec<(u32, u32)> = Vec::new();
            let mut all = inf.holders(v as u32);
            all.sort_unstable();
            for (id, n) in all {
                match kept.last_mut() {
                    Some((last, sum)) if *last == id => *sum += n,
                    _ => kept.push((id, n)),
                }
            }
            assert_eq!(kept, times[v], "the types that {v} is in");
        }
    }

    /// Regression: an unknown that was bound to another unknown had its
    /// list of types copied to that one, and kept. A thousand places with
    /// an unknown that is bound to the next a thousand times were a
    /// million entries, and 2 GB for a hundred lines of a program.
    #[test]
    fn an_unknown_bound_to_an_unknown_costs_one_step() {
        const PLACES: usize = 1000;
        const BOUND: usize = 1000;
        let mut inf = Infer::default();
        let first = inf.fresh();
        for place in 0..PLACES {
            let ty = Ty::Tuple(vec![first.clone(), Ty::Int, first.clone()]);
            let (parts, open) = inf.measure(&ty);
            inf.watch(ty, parts, &open, place as u32);
        }
        let before = entries(&inf);
        let mut last = first.clone();
        for _ in 0..BOUND {
            let next = inf.fresh();
            assert!(inf.unify(&last, &next));
            last = next;
        }
        // The note that one is the other, and the type that is watched
        // for what the one stands for, with its entry.
        assert_eq!(entries(&inf) - before, 3 * BOUND);
        recount(&inf);

        // A unification that binds the last one and fails leaves nothing.
        let more = inf.fresh();
        let was = state(&inf);
        let left = Ty::Tuple(vec![last.clone(), more.clone(), Ty::Int]);
        let right = Ty::Tuple(vec![more.clone(), Ty::List(Box::new(Ty::Int)), Ty::Str]);
        assert!(!inf.unify(&left, &right));
        assert!(state(&inf) == was);

        // The places are those of the last one: each has it twice.
        let pair = Ty::Tuple(vec![Ty::Int, more.clone()]);
        assert!(inf.unify(&last, &pair));
        assert!(inf.watched[..PLACES].iter().all(|w| w.parts == 8));
        recount(&inf);
        // And of what is in the type it is bound to.
        let wide = Ty::Tuple(vec![Ty::Int; 99]);
        assert!(inf.unify(&more, &wide));
        assert!(inf.watched[..PLACES].iter().all(|w| w.parts == 2 + 2 * 102));
        recount(&inf);

        // Too large through unknowns that are one: all of them are given
        // up, and the place that is named is the first.
        let mut inf = Infer::default();
        let first = inf.fresh();
        for place in 0..3 {
            let ty = Ty::Tuple(vec![first.clone(); 4 + place]);
            let (parts, open) = inf.measure(&ty);
            inf.watch(ty, parts, &open, place as u32);
        }
        let (second, third) = (inf.fresh(), inf.fresh());
        assert!(inf.unify(&first, &second));
        assert!(inf.unify(&third, &second));
        let large = Ty::Tuple(vec![Ty::Int; MAX_PARTS / 4]);
        assert!(inf.unify(&third, &large));
        let found = inf.take_too_large();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].place, Some(0));
        assert_eq!(found[0].size.parts, 1 + 4 * (MAX_PARTS / 4 + 1));
        for var in [&first, &second, &third] {
            assert_eq!(inf.shallow(var), Ty::Error);
            assert!(inf.gave_up(var));
        }
        assert_eq!(inf.watched[0].parts, 5);
        recount(&inf);
    }

    /// A random type of at most `depth` levels over the unknowns `vars`.
    fn random(seed: &mut u64, vars: &[Ty], depth: usize) -> Ty {
        let mut next = |n: u64| {
            *seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (*seed >> 33) % n
        };
        let kind = if depth == 0 { next(4) } else { next(9) };
        let inner = |seed: &mut u64| random(seed, vars, depth.saturating_sub(1));
        match kind {
            0..=2 => vars[next(vars.len() as u64) as usize].clone(),
            3 => [Ty::Int, Ty::Str, Ty::Bool][next(3) as usize].clone(),
            4 => Ty::List(Box::new(inner(seed))),
            5 | 6 => Ty::Tuple(vec![inner(seed), inner(seed)]),
            7 => Ty::Fn(vec![inner(seed)], Box::new(inner(seed))),
            _ => adt("Result", vec![inner(seed), inner(seed)]),
        }
    }

    /// Random unifications, of unknowns with unknowns more often than not
    /// and now and then with a type that makes a watched one too large:
    /// after each, what is kept is what a recount finds, and one that
    /// fails has changed nothing.
    #[test]
    fn what_is_kept_about_watched_types_is_what_a_recount_finds() {
        let mut seed: u64 = 0x5EED;
        let mut failed = 0;
        let mut given_up = 0;
        for _ in 0..200 {
            let mut inf = Infer::default();
            let mut vars: Vec<Ty> = (0..6).map(|_| inf.fresh()).collect();
            let large = Ty::Tuple(vec![Ty::Int; MAX_PARTS / 3]);
            for step in 0..60u64 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(step);
                match (seed >> 40) % 10 {
                    0..=2 => {
                        let ty = random(&mut seed, &vars, 2);
                        let (parts, open) = inf.measure(&ty);
                        // As the checker does: a type that is too large
                        // is an error, not a type to watch.
                        if parts <= MAX_PARTS && !open.is_empty() {
                            inf.watch(ty, parts, &open, step as u32);
                        }
                    }
                    3 => vars.push(inf.fresh()),
                    kind => {
                        let depth = if kind < 7 { 0 } else { 2 };
                        let a = random(&mut seed, &vars, depth);
                        let b = match (seed >> 50) % 6 {
                            0 => large.clone(),
                            1 => Ty::Tuple(vec![large.clone(), random(&mut seed, &vars, 1)]),
                            _ => random(&mut seed, &vars, depth),
                        };
                        let was = state(&inf);
                        if !inf.unify(&a, &b) {
                            failed += 1;
                            assert_eq!(state(&inf), was);
                        }
                        given_up += inf.take_too_large().len();
                    }
                }
                recount(&inf);
            }
            // Written out, the watched types are the same with the long
            // ways between unknowns cut short.
            let before: Vec<Ty> = inf.watched.iter().map(|w| inf.zonk(&w.ty)).collect();
            inf.shorten();
            let after: Vec<Ty> = inf.watched.iter().map(|w| inf.zonk(&w.ty)).collect();
            assert_eq!(before, after);
        }
        // Both happen often enough to be tested.
        assert!(failed > 2000 && given_up > 40, "{failed} {given_up}");
    }

    /// An unknown that is given up for the size of what it would stand for
    /// takes the unknowns of that with it, and a failed unification gives
    /// them back.
    #[test]
    fn what_is_given_up_takes_its_unknowns_with_it() {
        let mut inf = Infer::default();
        let (f, result, other) = (inf.fresh(), inf.fresh(), inf.fresh());
        let large = Ty::Tuple(vec![Ty::Int; MAX_PARTS]);
        let call = Ty::Fn(vec![large.clone()], Box::new(result.clone()));
        let was = state(&inf);
        assert!(!inf.unify(
            &Ty::Tuple(vec![f.clone(), Ty::Int]),
            &Ty::Tuple(vec![call.clone(), Ty::Str])
        ));
        assert_eq!(state(&inf), was);
        assert!(!inf.gave_up(&f) && !inf.gave_up(&result));

        assert!(inf.unify(&f, &call));
        assert_eq!(inf.take_too_large().len(), 1);
        assert!(inf.gave_up(&f) && inf.gave_up(&result) && !inf.gave_up(&other));
        assert_eq!(inf.shallow(&result), Ty::Error);
        assert!(!inf.has_unbound(&call));
        // An unknown that is bound to one that was given up is one too.
        assert!(inf.unify(&other, &result));
        assert_eq!(inf.shallow(&other), Ty::Error);
    }

    /// Two long types are shown where they differ, and one where it is
    /// not known.
    #[test]
    fn long_types_are_shown_at_the_place_that_matters() {
        let mut inf = Infer::default();
        let ints = |n: usize, last: Ty| {
            let mut items = vec![Ty::Int; n];
            items.push(last);
            Ty::Tuple(items)
        };
        let around = vec![AROUND.to_string()];
        // Short: in full, as they are written.
        let (a, b) = (ints(60, Ty::Str), ints(60, Ty::Int));
        let (left, right, notes) = inf.texts(&a, &b);
        assert_eq!((left, right), (a.to_string(), b.to_string()));
        assert!(notes.is_empty());

        // Long: the last of 301 differs.
        let (a, b) = (ints(300, Ty::Str), ints(300, Ty::Int));
        let (left, right, notes) = inf.texts(&a, &b);
        assert_eq!(
            (left.as_str(), right.as_str()),
            ("(..., Str)", "(..., Int)")
        );
        assert_eq!(notes, around);

        // Deep inside, through an unknown that is bound, and past a place
        // where one of them is not known.
        let unknown = inf.fresh();
        let inner = |t: Ty| {
            let f = Ty::Fn(vec![Ty::Int, t], Box::new(Ty::Bool));
            adt(
                "Map",
                vec![Ty::Str, adt("Option", vec![Ty::List(Box::new(f))])],
            )
        };
        let var = inf.fresh();
        assert!(inf.unify(&var, &inner(Ty::Float)));
        let a = Ty::Tuple(vec![
            unknown.clone(),
            ints(300, Ty::Int),
            var.clone(),
            Ty::Int,
        ]);
        let b = Ty::Tuple(vec![Ty::Int, ints(300, Ty::Int), inner(Ty::Str), Ty::Int]);
        let (left, right, notes) = inf.texts(&a, &b);
        assert_eq!(left, "(..., Map[..., List[fn(..., Float) -> ...]?], ...)");
        assert_eq!(right, "(..., Map[..., List[fn(..., Str) -> ...]?], ...)");
        assert_eq!(notes, around);
        // Nothing is kept of what was found out on the way.
        assert_eq!(inf.shallow(&unknown), unknown);
        // A result, and a function type that is the option's.
        let f = |r: Ty| {
            adt(
                "Option",
                vec![Ty::Fn(vec![ints(300, Ty::Int)], Box::new(r))],
            )
        };
        let (left, right, _) = inf.texts(&f(Ty::Int), &f(Ty::Unit));
        assert_eq!(
            (left.as_str(), right.as_str()),
            ("(fn(...) -> Int)?", "(fn(...) -> ())?")
        );

        // Different at the top: the beginning of each.
        let (left, right, notes) = inf.texts(&ints(300, Ty::Int), &Ty::Int);
        assert_eq!(left, clip(ints(300, Ty::Int).to_string(), SHOWN));
        assert_eq!(right, "Int");
        assert!(notes.is_empty());

        // The first unknown of a long type.
        let ty = Ty::Tuple(vec![
            ints(300, Ty::Int),
            Ty::List(Box::new(unknown.clone())),
            Ty::Int,
        ]);
        let way = inf.first_open(&ty).expect("an unknown");
        assert_eq!(inf.around(&ty, &way).text, "(..., List[_], ...)");
        assert_eq!(inf.first_open(&ints(3, Ty::Int)), None);
    }

    /// An unknown against a type is no difference: the place where two
    /// types differ is the one where they cannot both be what the unknowns
    /// before it have made them. Nothing of that is kept.
    #[test]
    fn two_types_differ_where_they_cannot_be_the_same() {
        let mut inf = Infer::default();
        let ints = |n: usize| Ty::Tuple(vec![Ty::Int; n]);
        let was = |inf: &Infer| (inf.trail.len(), inf.watched.len(), inf.too_large.len());
        // `(T, T)` against a long type and an `Int`: the second is where
        // it goes wrong, and `T` is the long type there.
        let t = inf.fresh();
        let (a, b) = (
            Ty::Tuple(vec![t.clone(), t.clone()]),
            Ty::Tuple(vec![ints(300), Ty::Int]),
        );
        let before = was(&inf);
        let (left, right, notes) = inf.texts(&a, &b);
        assert!(left.starts_with("(..., (Int, Int, Int, "), "{left}");
        assert!(left.ends_with("...)"), "{left}");
        assert_eq!(right, "(..., Int)");
        assert_eq!(notes, vec![AROUND.to_string()]);
        assert_eq!(inf.shallow(&t), t);
        assert_eq!(was(&inf), before);
        // An unknown that would be a part of itself.
        let (a, b) = (
            Ty::Tuple(vec![t.clone(), Ty::List(Box::new(t.clone())), ints(300)]),
            Ty::Tuple(vec![t.clone(), t.clone(), ints(300)]),
        );
        assert!(!inf.unify(&a, &b));
        let (left, right, _) = inf.texts(&a, &b);
        assert_eq!(
            (left.as_str(), right.as_str()),
            ("(..., List[_], ...)", "(..., _, ...)")
        );
        // Two that can be the same have no such place: the beginning of
        // each, and no note that says a difference is shown.
        let (a, b) = (
            Ty::Tuple(vec![t.clone(), ints(300)]),
            Ty::Tuple(vec![Ty::Int, ints(300)]),
        );
        let (left, right, notes) = inf.texts(&a, &b);
        assert!(left.starts_with("(_, (Int, ") && right.starts_with("(Int, (Int, "));
        assert!(notes.is_empty());
        assert_eq!(inf.shallow(&t), t);
        assert_eq!(was(&inf), before);
    }

    /// Where two long types differ in how many types are inside them, the
    /// beginnings of both are the same text, and a note has the numbers.
    #[test]
    fn two_types_of_different_lengths_are_told_apart_by_their_lengths() {
        let mut inf = Infer::default();
        let ints = |n: usize| Ty::Tuple(vec![Ty::Int; n]);
        let (left, right, notes) = inf.texts(&ints(300), &ints(301));
        assert_eq!(left, right);
        assert_eq!(
            notes,
            vec!["the types differ in length: a tuple of 300 elements against one of 301"]
        );
        let pair = |t: Ty| Ty::Tuple(vec![Ty::Str, t]);
        let (left, right, notes) = inf.texts(&pair(ints(300)), &pair(ints(301)));
        assert_eq!(left, right);
        assert!(left.starts_with("(..., (Int, Int, ") && left.ends_with("Int,...)"));
        assert_eq!(
            notes,
            vec![
                AROUND,
                "at that place they differ in length: a tuple of 300 elements against one of 301"
            ]
        );
        let f = |n: usize| Ty::List(Box::new(Ty::Fn(vec![Ty::Int; n], Box::new(Ty::Unit))));
        let (_, _, notes) = inf.texts(&f(1), &f(300));
        assert_eq!(
            notes[1],
            "at that place they differ in length: a function of 1 parameter against one of 300"
        );
        // Where both are short at the place, they are there to be read.
        let (left, right, notes) = inf.texts(
            &Ty::Tuple(vec![ints(300), ints(2)]),
            &Ty::Tuple(vec![ints(300), ints(3)]),
        );
        assert_eq!(
            (left.as_str(), right.as_str()),
            ("(..., (Int, Int))", "(..., (Int, Int, Int))")
        );
        assert_eq!(notes, vec![AROUND]);
    }

    /// No text of a type is longer than a few hundred characters, however
    /// deep the place is that it is shown at: the levels next to the place
    /// are written, and a note says how many are not.
    #[test]
    fn a_type_is_shown_in_a_text_of_bounded_length() {
        // The types are deep: made, gone through and let go of on a stack
        // that has the room.
        crate::stack::with_deep_stack(|| {
            for depth in [1, 5, 19, 20, 21, 100, 3_000] {
                for kind in 0..5 {
                    for long in [false, true] {
                        bounded(depth, kind, long);
                    }
                }
            }
        });
    }

    /// Lists, pairs, functions, options or all of them in turn, `depth` of
    /// them around two types that differ: an `Int` and a `Str`, or two long
    /// tuples that differ in their first elements.
    fn bounded(depth: usize, kind: usize, long: bool) {
        let longest = 4 + WAY + SHOWN + 3;
        let mut inf = Infer::default();
        let (mut a, mut b) = match long {
            false => (Ty::Int, Ty::Str),
            true => (Ty::Tuple(vec![Ty::Int; 300]), Ty::Tuple(vec![Ty::Str; 300])),
        };
        let wrap = |t: Ty, i: usize| match (kind + i * (kind / 4)) % 5 {
            0 => Ty::List(Box::new(t)),
            1 => Ty::Tuple(vec![Ty::Int, t]),
            2 => Ty::Fn(vec![Ty::Bool, t, Ty::Bool], Box::new(Ty::Int)),
            3 => adt("Option", vec![t]),
            _ => adt("Result", vec![t, Ty::Str]),
        };
        for i in 0..depth {
            (a, b) = (wrap(a, i), wrap(b, i));
        }
        let (left, right, notes) = inf.texts(&a, &b);
        if notes.is_empty() {
            // Short, and written whole.
            assert!(!long && left.chars().count() <= FULL, "{depth} {kind}");
            assert_eq!(left, a.to_string());
            return;
        }
        for text in [&left, &right] {
            assert!(text.chars().count() <= longest, "{depth} {kind}: {text}");
        }
        assert_ne!(left, right, "{depth} {kind}");
        assert_eq!(notes[0], AROUND);
        let told = notes.len() == 2;
        assert_eq!(told, left.starts_with("... "), "{depth} {kind}: {left}");
        assert_eq!(told, right.starts_with("... "), "{depth} {kind}: {right}");
        if told {
            let start = format!(
                "that place is {} types deep, and the `...` at the start stands for the outer ",
                depth + long as usize
            );
            assert!(notes[1].starts_with(&start), "{}", notes[1]);
        }
        let (x, y) = match long {
            false => ("Int", "Str"),
            true => ("(Int, ...)", "(Str, ...)"),
        };
        assert!(left.contains(x) && right.contains(y), "{left}\n{right}");
    }
}
