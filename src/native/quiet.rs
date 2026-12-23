//! Which code can make an object let go of a reference it holds.
//!
//! `xs[i]` and `p.name` read a value that a list or a struct holds. The
//! reader normally takes a reference of its own, because the object may
//! let go of the value at any time: `xs[i] = other`, `xs.pop()`. Where
//! nothing of that kind can run while the value is in use, the reference
//! of the object is enough, and the two count operations are left out
//! (`func.rs`, `peek` and the locals that borrow).
//!
//! "Nothing of that kind" is decided here, and only from what the code
//! says, never from what it is likely to do:
//!
//! - an assignment to a field or to an element whose type can hold a
//!   counted reference makes the object let go of the old value;
//! - so do the two intrinsics that shorten a list;
//! - a call of a function value may run anything;
//! - a call of a function is as its body is, and its callees.
//!
//! Everything else is *quiet*: arithmetic, comparisons, reading, building
//! new values, growing a list, input and output, giving a local a new
//! value (a local's reference is its own, not one that an object holds).
//! `==`, `<`, hashing and text of a map go through functions written in
//! Tarn, so those count as code that runs too: if one of them were not
//! quiet, nothing would be.

use crate::hir::{AdtKind, Expr, ExprKind, Function, Intrinsic, Place, Program, Stmt};
use crate::types::Ty;

/// For each function of the program, whether calling it is quiet.
pub(super) fn functions(program: &Program) -> Vec<bool> {
    let mut quiet: Vec<bool> = program.fns.iter().map(direct).collect();
    // A function is not quiet if one it calls is not: to a fixed point.
    loop {
        let mut changed = false;
        for (i, f) in program.fns.iter().enumerate() {
            if !quiet[i] {
                continue;
            }
            let Some(body) = &f.body else { continue };
            let mut holds = |place: &Place| counted_place(program, place);
            if disturbs(body, &quiet, &mut holds) {
                quiet[i] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let lang = &program.lang;
    let hooks = [lang.map_eq, lang.map_text, lang.map_hash];
    if hooks.iter().flatten().any(|f| !quiet[f.0 as usize]) {
        return vec![false; program.fns.len()];
    }
    quiet
}

/// What a function says by itself, before its callees are looked at.
fn direct(f: &Function) -> bool {
    match (f.intrinsic, &f.body) {
        (Some(which), _) => !lets_go(which),
        (None, Some(_)) => true,
        (None, None) => false,
    }
}

/// Whether what the runtime does for an intrinsic takes a value out of an
/// object that held it. Every intrinsic is named: a new one has to say.
fn lets_go(which: Intrinsic) -> bool {
    use Intrinsic::*;
    match which {
        // The last element leaves the list; the elements after a length do.
        ListTakeLast | ListTruncate => true,
        // These read their arguments, make new values, or add to a list.
        Panic | Str | Repr | Same | Hash | Caller | IntToFloat | WrapAdd | WrapSub | WrapMul
        | FloatAbs | FloatFloor | FloatCeil | FloatRound | FloatTrunc | FloatSqrt | FloatPow
        | FloatExp | FloatLn | FloatSin | FloatCos | FloatToIntRaw | FloatFixedRaw | StrLen
        | StrSub | StrPack | StrConcatAll | StrParseFloatRaw | StrFind | ListLen | ListPush
        | ListCopies | SysWrite | SysFlush | SysRead | SysErrno | FsRead | FsWrite | FsKind
        | FsList | FsMkdir | FsRemove | ProcRun | ProcOut | ProcErr | ClockNow | ClockSleep
        | EnvGet | ArgCount | ArgAt => false,
    }
}

/// True if evaluating `e` can make an object let go of a reference.
/// `holds` says whether the place of an assignment can hold one.
pub(super) fn disturbs(e: &Expr, quiet: &[bool], holds: &mut dyn FnMut(&Place) -> bool) -> bool {
    match &e.kind {
        ExprKind::CallValue { .. } => return true,
        ExprKind::Call { func, .. } if !quiet[func.0 as usize] => return true,
        ExprKind::Block(stmts, _) => {
            for s in stmts {
                if let Stmt::Assign { place, .. } = s
                    && !matches!(place, Place::Local(_))
                    && holds(place)
                {
                    return true;
                }
            }
        }
        _ => {}
    }
    let mut found = false;
    e.each_child(&mut |c| found = found || disturbs(c, quiet, holds));
    found
}

/// The same for a statement.
pub(super) fn stmt_disturbs(
    s: &Stmt,
    quiet: &[bool],
    holds: &mut dyn FnMut(&Place) -> bool,
) -> bool {
    match s {
        Stmt::Expr(e) => disturbs(e, quiet, holds),
        Stmt::Let { value, else_, .. } => {
            disturbs(value, quiet, holds)
                || else_.as_ref().is_some_and(|e| disturbs(e, quiet, holds))
        }
        Stmt::Assign { place, value } => {
            let inside = match place {
                Place::Local(_) => false,
                Place::Field(object, _) => holds(place) || disturbs(object, quiet, holds),
                Place::Index(list, index) => {
                    holds(place) || disturbs(list, quiet, holds) || disturbs(index, quiet, holds)
                }
            };
            inside || disturbs(value, quiet, holds)
        }
    }
}

/// Whether the field or element that is assigned to can hold a counted
/// reference, judged without the type arguments of the function: a type
/// parameter can.
fn counted_place(program: &Program, place: &Place) -> bool {
    match place {
        Place::Local(_) => false,
        Place::Field(object, index) => match &object.ty {
            Ty::Adt(id, _, _) => match &program.adts[id.0 as usize].kind {
                AdtKind::Struct(fields) => fields
                    .get(*index as usize)
                    .is_none_or(|f| counted(program, &f.ty, 0)),
                AdtKind::Enum(_) => true,
            },
            _ => true,
        },
        Place::Index(list, _) => match &list.ty {
            Ty::List(item) => counted(program, item, 0),
            _ => true,
        },
    }
}

/// Whether a value of the type can be or contain a counted reference.
/// When in doubt, it can.
fn counted(program: &Program, ty: &Ty, depth: usize) -> bool {
    match ty {
        Ty::Int | Ty::Float | Ty::Bool | Ty::Unit | Ty::Never => false,
        Ty::Tuple(items) => depth > 8 || items.iter().any(|t| counted(program, t, depth + 1)),
        // An enum whose variants have no fields is a number.
        Ty::Adt(id, _, _) => match &program.adts[id.0 as usize].kind {
            AdtKind::Enum(variants) => variants.iter().any(|v| !v.fields.is_empty()),
            AdtKind::Struct(_) => true,
        },
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use crate::check;
    use crate::source::SourceMap;

    /// If an edit to `std/` makes one of the functions behind `==`, text
    /// and hashing of a map disturb, nothing is quiet any more and native
    /// code counts every read again, without any program behaving
    /// differently. This is what would notice.
    #[test]
    fn the_library_is_quiet_where_it_has_to_be() {
        let mut map = SourceMap::new();
        let checked = check::check(&mut map, "p.tarn", "fn main(w: World) {}\n", &|_| None);
        assert!(!checked.has_errors());
        let program = &checked.program;
        let quiet = super::functions(program);
        let lang = &program.lang;
        for hook in [lang.map_eq, lang.map_text, lang.map_hash] {
            let hook = hook.expect("the library has the hooks of a map");
            let name = &program.fns[hook.0 as usize].name;
            assert!(quiet[hook.0 as usize], "`{name}` is not quiet");
        }
        let is = |name: &str| {
            let at = program.fns.iter().position(|f| f.name == name);
            quiet[at.unwrap_or_else(|| panic!("the library has no `{name}`"))]
        };
        // What reads, builds and grows.
        for name in [
            "List.len",
            "List.push",
            "List.get",
            "Map.get",
            "Map.has",
            "Str.slice",
        ] {
            assert!(is(name), "`{name}` is not quiet");
        }
        // What takes a value out of an object, itself or through a callee.
        for name in [
            "List.pop",
            "List.clear",
            "List.remove",
            "List.sort",
            "Map.set",
            "Map.remove",
        ] {
            assert!(!is(name), "`{name}` is quiet");
        }
        // What calls a function it was given.
        for name in ["List.map", "List.each", "Option.map"] {
            assert!(!is(name), "`{name}` is quiet");
        }
    }
}
