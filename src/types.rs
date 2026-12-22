//! Types as the checker and the backends see them.

use std::fmt;
use std::rc::Rc;

/// Index of a struct or enum in [`crate::hir::Program::adts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AdtId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    /// The type of expressions that do not finish.
    Never,
    List(Box<Ty>),
    Tuple(Vec<Ty>),
    Fn(Vec<Ty>, Box<Ty>),
    /// A struct or enum with its type arguments. The name is carried along
    /// so that a type can be shown without the program at hand.
    Adt(AdtId, Rc<str>, Vec<Ty>),
    /// A type parameter of the function or type being checked.
    Param(u32, Rc<str>),
    /// A type not yet known; solved by inference.
    Var(u32),
    /// The type of something already reported as an error. It is compatible
    /// with everything, so that one mistake gives one message.
    Error,
}

impl Ty {
    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    /// Replaces type parameters by the given arguments.
    pub fn subst(&self, args: &[Ty]) -> Ty {
        match self {
            Ty::Param(i, _) => args
                .get(*i as usize)
                .cloned()
                .unwrap_or_else(|| self.clone()),
            Ty::List(t) => Ty::List(Box::new(t.subst(args))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| t.subst(args)).collect()),
            Ty::Fn(ps, r) => Ty::Fn(
                ps.iter().map(|t| t.subst(args)).collect(),
                Box::new(r.subst(args)),
            ),
            Ty::Adt(id, name, ts) => Ty::Adt(
                *id,
                name.clone(),
                ts.iter().map(|t| t.subst(args)).collect(),
            ),
            _ => self.clone(),
        }
    }

    /// True if no type parameter and no unknown occurs in the type.
    pub fn is_concrete(&self) -> bool {
        match self {
            Ty::Param(..) | Ty::Var(_) | Ty::Error => false,
            Ty::List(t) => t.is_concrete(),
            Ty::Tuple(ts) => ts.iter().all(Ty::is_concrete),
            Ty::Fn(ps, r) => ps.iter().all(Ty::is_concrete) && r.is_concrete(),
            Ty::Adt(_, _, ts) => ts.iter().all(Ty::is_concrete),
            _ => true,
        }
    }

    /// True for the types whose values are plain words, not references.
    pub fn is_plain(&self) -> bool {
        matches!(
            self,
            Ty::Int | Ty::Float | Ty::Bool | Ty::Unit | Ty::Never | Ty::Error
        )
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn list(f: &mut fmt::Formatter<'_>, ts: &[Ty]) -> fmt::Result {
            for (i, t) in ts.iter().enumerate() {
                if i > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{t}")?;
            }
            Ok(())
        }
        match self {
            Ty::Int => f.write_str("Int"),
            Ty::Float => f.write_str("Float"),
            Ty::Bool => f.write_str("Bool"),
            Ty::Str => f.write_str("Str"),
            Ty::Unit => f.write_str("()"),
            Ty::Never => f.write_str("Never"),
            Ty::List(t) => write!(f, "List[{t}]"),
            Ty::Tuple(ts) => {
                f.write_str("(")?;
                list(f, ts)?;
                f.write_str(")")
            }
            Ty::Fn(ps, r) => {
                f.write_str("fn(")?;
                list(f, ps)?;
                f.write_str(")")?;
                if **r != Ty::Unit {
                    write!(f, " -> {r}")
                } else {
                    Ok(())
                }
            }
            Ty::Adt(_, name, ts) if &**name == "Option" && ts.len() == 1 => {
                // `fn() -> T?` would give the `?` to `T`.
                if matches!(ts[0], Ty::Fn(..)) {
                    write!(f, "({})?", ts[0])
                } else {
                    write!(f, "{}?", ts[0])
                }
            }
            Ty::Adt(_, name, ts) => {
                f.write_str(name)?;
                if !ts.is_empty() {
                    f.write_str("[")?;
                    list(f, ts)?;
                    f.write_str("]")?;
                }
                Ok(())
            }
            Ty::Param(_, name) => f.write_str(name),
            Ty::Var(_) => f.write_str("_"),
            Ty::Error => f.write_str("?"),
        }
    }
}
