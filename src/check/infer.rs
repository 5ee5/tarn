//! Type unknowns and unification.

use crate::types::Ty;

/// The unknown types of one function body and what is known about them.
#[derive(Default)]
pub struct Infer {
    vars: Vec<Option<Ty>>,
    /// Bound variables in the order they were bound, for undoing.
    trail: Vec<u32>,
}

impl Infer {
    pub fn fresh(&mut self) -> Ty {
        self.vars.push(None);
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

    pub fn has_unbound(&self, ty: &Ty) -> bool {
        let mut out = Vec::new();
        self.unbound(ty, &mut out);
        !out.is_empty()
    }

    pub fn bind(&mut self, var: u32, ty: Ty) {
        self.vars[var as usize] = Some(ty);
        self.trail.push(var);
    }

    fn occurs(&self, var: u32, ty: &Ty) -> bool {
        match ty {
            Ty::Var(v) => match &self.vars[*v as usize] {
                Some(bound) => self.occurs(var, bound),
                None => *v == var,
            },
            Ty::List(t) => self.occurs(var, t),
            Ty::Tuple(ts) | Ty::Adt(_, _, ts) => ts.iter().any(|t| self.occurs(var, t)),
            Ty::Fn(ps, r) => ps.iter().any(|t| self.occurs(var, t)) || self.occurs(var, r),
            _ => false,
        }
    }

    /// Makes two types equal if that is possible. On failure nothing changes.
    pub fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let mark = self.trail.len();
        if self.unify_inner(a, b) {
            true
        } else {
            for var in self.trail.drain(mark..) {
                self.vars[var as usize] = None;
            }
            false
        }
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
            (Ty::Var(x), other) | (other, Ty::Var(x)) => {
                if self.occurs(*x, other) {
                    return false;
                }
                self.bind(*x, other.clone());
                true
            }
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
