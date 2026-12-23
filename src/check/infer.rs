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
//! given up as [`Ty::Error`], which ends the growth and the messages that
//! would follow from it, and the checker is told ([`Infer::take_too_large`]).
//!
//! The work this adds to a binding is one step for each time the unknown is
//! in a watched type and each unknown of what it is bound to, and each such
//! step stands for a part that the type has from then on: it is no more
//! than writing the watched types out, which the end of a body does anyway.

use std::collections::HashSet;

use super::instances::MAX_PARTS;
use super::large::{SHOWN, brief};
use crate::types::Ty;

/// Counting for a message stops here.
const MOST_COUNTED: usize = 1_000_000;

/// The unknown types of one function body and what is known about them.
#[derive(Default)]
pub struct Infer {
    vars: Vec<Option<Ty>>,
    /// Bound variables in the order they were bound, for undoing.
    trail: Vec<u32>,
    /// The types that must stay within the limit while their unknowns are
    /// bound. A bound unknown is watched too, as the type `Var`.
    watched: Vec<Watched>,
    /// For each unknown, the watched types it is in, each with the number
    /// of times; a type may be there more than once, and the times add up.
    /// The list of a bound unknown is the one it had when it was bound.
    seen_in: Vec<Vec<(u32, u32)>>,
    /// What one unification has added to `watched` and `seen_in`, for
    /// undoing: the length `watched` had, the types that grew and by how
    /// much, and the unknowns whose lists got an entry.
    undo: Undo,
    /// What has grown past the limit and was not yet reported.
    too_large: Vec<TooLarge>,
}

struct Watched {
    ty: Ty,
    /// The number its place has for the checker; `None` for what an
    /// unknown stands for.
    place: Option<u32>,
    /// The number of parts, counted through the bindings there are.
    parts: usize,
}

#[derive(Default)]
struct Undo {
    watched: usize,
    grown: Vec<(u32, usize)>,
    seen: Vec<u32>,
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

impl Infer {
    pub fn fresh(&mut self) -> Ty {
        self.vars.push(None);
        self.seen_in.push(Vec::new());
        Ty::Var(self.vars.len() as u32 - 1)
    }

    /// Follows bound variables at the top of the type only.
    pub fn shallow(&self, ty: &Ty) -> Ty {
        let mut t = ty;
        while let Ty::Var(v) = t {
            match &self.vars[*v as usize] {
                Some(bound) => t = bound,
                None => break,
            }
        }
        t.clone()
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
    /// unknowns, and cut where it gets long. A type that is too large to
    /// write out is not written out for this.
    pub fn text(&self, ty: &Ty) -> String {
        brief(self.shown(ty).to_string(), SHOWN)
    }

    /// A type with every bound variable replaced, if it is no larger than
    /// a type may be, and the beginning of it otherwise: as much as
    /// [`Infer::text`] shows, with `Ty::Error` for the rest.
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
        self.vars[var as usize] = Some(ty);
        self.trail.push(var);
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
            self.seen_in[*v as usize].push((id, *times));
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
    fn head<'t>(&'t self, ty: &'t Ty) -> &'t Ty {
        let mut t = ty;
        while let Ty::Var(v) = t {
            match &self.vars[*v as usize] {
                Some(bound) => t = bound,
                None => break,
            }
        }
        t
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
                let mut done = list(ps, out, left);
                out.push(')');
                if *self.head(r) != Ty::Unit {
                    out.push_str(" -> ");
                    done = done && list(std::slice::from_ref(&**r), out, left);
                }
                done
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
        let mark = self.trail.len();
        let reported = self.too_large.len();
        self.undo.watched = self.watched.len();
        self.undo.grown.clear();
        self.undo.seen.clear();
        if self.unify_inner(a, b) {
            true
        } else {
            for var in self.trail.drain(mark..) {
                self.vars[var as usize] = None;
            }
            self.forget(self.undo.watched, 0, 0);
            self.too_large.truncate(reported);
            false
        }
    }

    /// Takes back what was added to the watched types since `watched` had
    /// the length `watched` and the lists of `undo` the lengths `grown`
    /// and `seen`.
    fn forget(&mut self, watched: usize, grown: usize, seen: usize) {
        for (id, by) in self.undo.grown.drain(grown..) {
            self.watched[id as usize].parts -= by;
        }
        for v in self.undo.seen.drain(seen..) {
            self.seen_in[v as usize].pop();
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

    /// Binds the unknown `x` to `other` in the course of unification. False
    /// if `x` occurs in `other`: no type is a part of itself.
    fn solve(&mut self, x: u32, other: &Ty) -> bool {
        let (parts, open) = self.measure(other);
        if parts > MAX_PARTS {
            // `x` would stand for a type that is too large. (Whether `x`
            // occurs in it has not been looked at to the end; it is an
            // error either way.)
            self.give_up(None, other);
            self.bind(x, Ty::Error);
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
        let before = (
            self.watched.len(),
            self.undo.grown.len(),
            self.undo.seen.len(),
        );
        // The types that `x` is in grow by what it stands for, and its
        // unknowns are theirs from now on. The list stays with `x`, since
        // the binding may be undone.
        let holders = std::mem::take(&mut self.seen_in[x as usize]);
        let mut too_large = None;
        for &(id, times) in &holders {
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
                self.seen_in[v as usize].push((id, times * in_other));
                self.undo.seen.push(v);
            }
        }
        self.seen_in[x as usize] = holders;
        if let Some(id) = too_large {
            // `x` is given up, and the types it is in are as they were.
            let holder = &self.watched[id as usize];
            let (ty, place) = (holder.ty.clone(), holder.place);
            self.give_up(place, &ty);
            self.forget(before.0, before.1, before.2);
            self.vars[x as usize] = Some(Ty::Error);
            return true;
        }
        // What `x` stands for grows when an unknown in it is bound.
        if !open.is_empty() {
            let id = self.watched.len() as u32;
            self.watched.push(Watched {
                ty: Ty::Var(x),
                place: None,
                parts,
            });
            for &(v, times) in &open {
                self.seen_in[v as usize].push((id, times));
                self.undo.seen.push(v);
            }
        }
        true
    }

    fn unify_inner(&mut self, a: &Ty, b: &Ty) -> bool {
        let a = self.shallow(a);
        let b = self.shallow(b);
        match (&a, &b) {
            // Meeting a broken type settles a variable: what depends on it
            // is not reported a second time.
            (Ty::Error, Ty::Var(x)) | (Ty::Var(x), Ty::Error) => {
                self.bind(*x, Ty::Error);
                true
            }
            (Ty::Error, _) | (_, Ty::Error) => true,
            (Ty::Var(x), Ty::Var(y)) if x == y => true,
            (Ty::Var(x), other) | (other, Ty::Var(x)) => self.solve(*x, other),
            (Ty::Int, Ty::Int)
            | (Ty::Float, Ty::Float)
            | (Ty::Bool, Ty::Bool)
            | (Ty::Str, Ty::Str)
            | (Ty::Unit, Ty::Unit)
            | (Ty::Never, Ty::Never) => true,
            (Ty::Param(x, _), Ty::Param(y, _)) => x == y,
            (Ty::List(x), Ty::List(y)) => self.unify_inner(x, y),
            (Ty::Tuple(xs), Ty::Tuple(ys)) => {
                xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.unify_inner(x, y))
            }
            (Ty::Fn(xs, xr), Ty::Fn(ys, yr)) => {
                xs.len() == ys.len()
                    && xs.iter().zip(ys).all(|(x, y)| self.unify_inner(x, y))
                    && self.unify_inner(xr, yr)
            }
            (Ty::Adt(x, _, xs), Ty::Adt(y, _, ys)) => {
                x == y
                    && xs.len() == ys.len()
                    && xs.iter().zip(ys).all(|(x, y)| self.unify_inner(x, y))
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
        for i in 0..40 {
            plain = around(plain, i);
            ty = around(ty, i);
            let whole = plain.to_string();
            assert_eq!(inf.text(&plain), brief(whole.clone(), SHOWN));
            assert_eq!(inf.text(&ty), brief(whole.clone(), SHOWN));
            // Cut by parts instead of by the whole text.
            let start = inf.start(&ty, &mut { SHOWN }).to_string();
            let cut: String = whole.chars().take(SHOWN).collect();
            assert!(start.starts_with(&cut), "{start}\n{whole}");
            let var = inf.fresh();
            assert!(inf.unify(&var, &ty));
            ty = var;
        }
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
}
