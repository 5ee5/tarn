//! The universal operations (SPEC 10): equality, ordering, hashing and text
//! for a value of any type, driven by the type's descriptor.
//!
//! These mirror `equal`, `compare`, `hash` and `write_text` of the
//! interpreter line by line; the two must agree on every value.
//!
//! A value is given by the address of its words: one word for a number or
//! the address of an object, several for a tuple or enum that is laid flat
//! (`docs/VALUES.md`). The fields of a tuple, struct or variant lie one
//! after the other, each as many words as its type says, in the value
//! itself if it is flat and in its object otherwise.

use core::cmp::Ordering;

use crate::alloc::Buf;
use crate::fail::{self, tarn_entry};
use crate::obj::*;
use crate::start;
use crate::strs;
use crate::text::{self, Sink};

fn check_stack(pos: u64) {
    let here = 0u8;
    if (&here as *const u8 as usize) < start::tarn_stack_limit.get() {
        fail::fail(pos, b"stack overflow");
    }
}

/// Runs a `Map` hook. The hooks are library code: if the operation was
/// asked for by the program's own code, that place becomes the entry.
fn in_library<R>(pos: u64, f: impl FnOnce() -> R) -> R {
    if pos == 0 {
        return f();
    }
    let saved = tarn_entry.get();
    tarn_entry.set(pos);
    let result = f();
    tarn_entry.set(saved);
    result
}

/// The fields of the tuple or struct at `at`.
unsafe fn fields(desc: &Desc, at: *const u64) -> *const u64 {
    unsafe {
        if desc.words > 1 {
            at
        } else {
            (*at as *const u8).add(FIELDS) as *const u64
        }
    }
}

/// The index of the variant of the enum value at `at`, and its fields.
/// A variant without fields has none to look at.
unsafe fn variant(desc: &Desc, at: *const u64) -> (u64, *const u64) {
    unsafe {
        if desc.words > 1 {
            return (*at, at.add(1));
        }
        let v = *at;
        if v < FIRST_POINTER {
            (v, core::ptr::null())
        } else {
            let object = v as *const u8;
            (
                *(object.add(FIELDS) as *const u64),
                object.add(ENUM_FIELDS) as *const u64,
            )
        }
    }
}

/// An element of a list, copied out of it: looking at the element may run
/// code of the program (the `Map` hooks), which may change the list.
unsafe fn item(list: *const List, i: usize, words: usize) -> [u64; MAX_WORDS] {
    let mut out = [0; MAX_WORDS];
    unsafe {
        let from = ((*list).items as *const u64).add(i * words);
        if words == 1 {
            out[0] = *from;
        } else {
            core::ptr::copy_nonoverlapping(from, out.as_mut_ptr(), words);
        }
    }
    out
}

unsafe fn text_of<'a>(at: *const u64) -> &'a [u8] {
    unsafe { (*(*at as *const Str)).bytes() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_eq(desc: &Desc, a: u64, b: u64, pos: u64) -> i64 {
    unsafe { eq(desc, &a, &b, pos) as i64 }
}

/// As `tarn_eq`, for values of several words, given by their addresses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_eq_at(desc: &Desc, a: *const u64, b: *const u64, pos: u64) -> i64 {
    unsafe { eq(desc, a, b, pos) as i64 }
}

unsafe fn eq(desc: &Desc, a: *const u64, b: *const u64, pos: u64) -> bool {
    unsafe {
        match desc.kind {
            INT | BOOL | UNIT | NEVER => *a == *b,
            FLOAT => f64::from_bits(*a) == f64::from_bits(*b),
            STR => text_of(a) == text_of(b),
            // Functions are equal only if they are the same object.
            FN => *a == *b,
            LIST => {
                check_stack(pos);
                let (x, y) = (*a as *const List, *b as *const List);
                let len = (*x).len;
                if len != (*y).len {
                    return false;
                }
                let elem = desc.elem();
                let mut i = 0;
                // Comparing elements may run code of the program (the
                // `Map` hooks), which may change the lists.
                while i < len {
                    if i >= (*x).len || i >= (*y).len {
                        return false;
                    }
                    let (p, q) = (item(x, i, elem.words), item(y, i, elem.words));
                    if !eq(elem, p.as_ptr(), q.as_ptr(), pos) {
                        return false;
                    }
                    i += 1;
                }
                true
            }
            TUPLE | STRUCT => {
                check_stack(pos);
                if !desc.hooks.is_null() {
                    return in_library(pos, || ((*desc.hooks).eq)(*a as i64, *b as i64) != 0);
                }
                let (mut p, mut q) = (fields(desc, a), fields(desc, b));
                for i in 0..desc.n as usize {
                    let field = desc.field(i);
                    if !eq(field, p, q, pos) {
                        return false;
                    }
                    (p, q) = (p.add(field.words), q.add(field.words));
                }
                true
            }
            ENUM => {
                let ((t, mut p), (u, mut q)) = (variant(desc, a), variant(desc, b));
                if t != u {
                    return false;
                }
                let variant = desc.variant(t as usize);
                if variant.n == 0 {
                    return true;
                }
                check_stack(pos);
                for i in 0..variant.n as usize {
                    let field = variant.field(i);
                    if !eq(field, p, q, pos) {
                        return false;
                    }
                    (p, q) = (p.add(field.words), q.add(field.words));
                }
                true
            }
            _ => fail::fatal(b"internal error: equality of a value without a type"),
        }
    }
}

/// Identity (SPEC 10.1). What cannot change has none: strings are compared
/// by their bytes, tuples and enum values part by part.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_same(desc: &Desc, a: u64, b: u64, pos: u64) -> i64 {
    unsafe { same(desc, &a, &b, pos) as i64 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_same_at(desc: &Desc, a: *const u64, b: *const u64, pos: u64) -> i64 {
    unsafe { same(desc, a, b, pos) as i64 }
}

unsafe fn same(desc: &Desc, a: *const u64, b: *const u64, pos: u64) -> bool {
    unsafe {
        match desc.kind {
            STR => text_of(a) == text_of(b),
            TUPLE => {
                check_stack(pos);
                let (mut p, mut q) = (fields(desc, a), fields(desc, b));
                for i in 0..desc.n as usize {
                    let field = desc.field(i);
                    if !same(field, p, q, pos) {
                        return false;
                    }
                    (p, q) = (p.add(field.words), q.add(field.words));
                }
                true
            }
            ENUM => {
                let ((t, mut p), (u, mut q)) = (variant(desc, a), variant(desc, b));
                if t != u {
                    return false;
                }
                let variant = desc.variant(t as usize);
                if variant.n == 0 {
                    return true;
                }
                check_stack(pos);
                for i in 0..variant.n as usize {
                    let field = variant.field(i);
                    if !same(field, p, q, pos) {
                        return false;
                    }
                    (p, q) = (p.add(field.words), q.add(field.words));
                }
                true
            }
            // Numbers by their bits, floats too; lists, structs and
            // functions are objects.
            _ => *a == *b,
        }
    }
}

/// -1, 0 or 1. Inside a structure a NaN counts as equal to everything.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_cmp(desc: &Desc, a: u64, b: u64, pos: u64) -> i64 {
    unsafe { cmp(desc, &a, &b, pos) as i64 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_cmp_at(desc: &Desc, a: *const u64, b: *const u64, pos: u64) -> i64 {
    unsafe { cmp(desc, a, b, pos) as i64 }
}

unsafe fn cmp(desc: &Desc, a: *const u64, b: *const u64, pos: u64) -> Ordering {
    unsafe {
        match desc.kind {
            INT => (*a as i64).cmp(&(*b as i64)),
            BOOL | UNIT | NEVER => (*a).cmp(&*b),
            FLOAT => f64::from_bits(*a)
                .partial_cmp(&f64::from_bits(*b))
                .unwrap_or(Ordering::Equal),
            STR => text_of(a).cmp(text_of(b)),
            FN => fail::fail(pos, b"functions cannot be ordered"),
            LIST => {
                check_stack(pos);
                let (x, y) = (*a as *const List, *b as *const List);
                let elem = desc.elem();
                let mut i = 0;
                loop {
                    match (i < (*x).len, i < (*y).len) {
                        (true, true) => {
                            let (p, q) = (item(x, i, elem.words), item(y, i, elem.words));
                            let order = cmp(elem, p.as_ptr(), q.as_ptr(), pos);
                            if order != Ordering::Equal {
                                return order;
                            }
                        }
                        (false, false) => return Ordering::Equal,
                        (false, true) => return Ordering::Less,
                        (true, false) => return Ordering::Greater,
                    }
                    i += 1;
                }
            }
            TUPLE | STRUCT => {
                if !desc.hooks.is_null() {
                    fail::fail(pos, b"maps cannot be ordered");
                }
                check_stack(pos);
                let (mut p, mut q) = (fields(desc, a), fields(desc, b));
                for i in 0..desc.n as usize {
                    let field = desc.field(i);
                    let order = cmp(field, p, q, pos);
                    if order != Ordering::Equal {
                        return order;
                    }
                    (p, q) = (p.add(field.words), q.add(field.words));
                }
                Ordering::Equal
            }
            ENUM => {
                let ((t, mut p), (u, mut q)) = (variant(desc, a), variant(desc, b));
                if t != u {
                    return t.cmp(&u);
                }
                let variant = desc.variant(t as usize);
                if variant.n == 0 {
                    return Ordering::Equal;
                }
                check_stack(pos);
                for i in 0..variant.n as usize {
                    let field = variant.field(i);
                    let order = cmp(field, p, q, pos);
                    if order != Ordering::Equal {
                        return order;
                    }
                    (p, q) = (p.add(field.words), q.add(field.words));
                }
                Ordering::Equal
            }
            _ => fail::fatal(b"internal error: ordering of a value without a type"),
        }
    }
}

const SEED: u64 = 0xcbf2_9ce4_8422_2325;

fn mix(h: u64, x: u64) -> u64 {
    (h ^ x).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23)
        ^ x.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// A hash that agrees with equality.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_hash(desc: &Desc, v: u64, pos: u64) -> u64 {
    unsafe { hash(desc, &v, pos) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_hash_at(desc: &Desc, v: *const u64, pos: u64) -> u64 {
    unsafe { hash(desc, v, pos) }
}

unsafe fn hash(desc: &Desc, at: *const u64, pos: u64) -> u64 {
    unsafe {
        match desc.kind {
            UNIT | NEVER => SEED,
            INT | BOOL => mix(SEED, *at),
            // 0.0 and -0.0 are equal and must hash alike.
            FLOAT => mix(SEED, if f64::from_bits(*at) == 0.0 { 0 } else { *at }),
            STR => {
                let bytes = text_of(at);
                let mut h = SEED;
                for &b in bytes {
                    h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
                }
                mix(h, bytes.len() as u64)
            }
            FN => mix(SEED, *at),
            LIST => {
                check_stack(pos);
                let list = *at as *const List;
                let elem = desc.elem();
                let mut h = SEED;
                let mut i = 0;
                while i < (*list).len {
                    let p = item(list, i, elem.words);
                    h = mix(h, hash(elem, p.as_ptr(), pos));
                    i += 1;
                }
                mix(h, i as u64)
            }
            TUPLE | STRUCT => {
                check_stack(pos);
                if !desc.hooks.is_null() {
                    return in_library(pos, || ((*desc.hooks).hash)(*at as i64)) as u64;
                }
                let mut h = SEED;
                let mut p = fields(desc, at);
                for i in 0..desc.n as usize {
                    let field = desc.field(i);
                    h = mix(h, hash(field, p, pos));
                    p = p.add(field.words);
                }
                h
            }
            ENUM => {
                let (t, mut p) = variant(desc, at);
                let mut h = mix(SEED, t + 1);
                let variant = desc.variant(t as usize);
                if variant.n == 0 {
                    return h;
                }
                check_stack(pos);
                for i in 0..variant.n as usize {
                    let field = variant.field(i);
                    h = mix(h, hash(field, p, pos));
                    p = p.add(field.words);
                }
                h
            }
            _ => fail::fatal(b"internal error: hash of a value without a type"),
        }
    }
}

/// The text of a value (SPEC 10.4), as a new string. `quoted`: write a
/// string with quotes and escapes, as `repr` does and as strings inside
/// other values are written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_text(desc: &Desc, v: u64, quoted: u64, pos: u64) -> *mut Str {
    unsafe { tarn_text_at(desc, &v, quoted, pos) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_text_at(
    desc: &Desc,
    v: *const u64,
    quoted: u64,
    pos: u64,
) -> *mut Str {
    let mut out = Buf::new(strs::HEAD);
    unsafe {
        write(desc, v, quoted != 0, &mut out, pos);
    }
    strs::finish(out)
}

unsafe fn write(desc: &Desc, at: *const u64, quoted: bool, out: &mut Buf, pos: u64) {
    unsafe {
        match desc.kind {
            UNIT | NEVER => out.put(b"()"),
            INT => text::int(*at as i64, out),
            FLOAT => text::float(f64::from_bits(*at), out),
            BOOL => out.put(if *at != 0 { b"true" } else { b"false" }),
            STR => {
                let bytes = text_of(at);
                if quoted {
                    text::quoted(bytes, out);
                } else {
                    out.put(bytes);
                }
            }
            FN => out.put(b"<fn>"),
            LIST => {
                check_stack(pos);
                let list = *at as *const List;
                let elem = desc.elem();
                out.put(b"[");
                let mut i = 0;
                while i < (*list).len {
                    if i > 0 {
                        out.put(b", ");
                    }
                    let p = item(list, i, elem.words);
                    write(elem, p.as_ptr(), true, out, pos);
                    i += 1;
                }
                out.put(b"]");
            }
            TUPLE => {
                check_stack(pos);
                out.put(b"(");
                let mut p = fields(desc, at);
                for i in 0..desc.n as usize {
                    if i > 0 {
                        out.put(b", ");
                    }
                    let field = desc.field(i);
                    write(field, p, true, out, pos);
                    p = p.add(field.words);
                }
                out.put(b")");
            }
            STRUCT => {
                check_stack(pos);
                if !desc.hooks.is_null() {
                    let s = in_library(pos, || ((*desc.hooks).text)(*at as i64)) as *mut Str;
                    out.put((*s).bytes());
                    tarn_decref(s as u64);
                    return;
                }
                out.put((*desc.name).bytes());
                out.put(b"(");
                let mut p = fields(desc, at);
                for i in 0..desc.n as usize {
                    if i > 0 {
                        out.put(b", ");
                    }
                    out.put(desc.field_name(i).bytes());
                    out.put(b": ");
                    let field = desc.field(i);
                    write(field, p, true, out, pos);
                    p = p.add(field.words);
                }
                out.put(b")");
            }
            ENUM => {
                let (t, mut p) = variant(desc, at);
                let variant = desc.variant(t as usize);
                out.put((*variant.name).bytes());
                if variant.n == 0 {
                    return;
                }
                check_stack(pos);
                out.put(b"(");
                for i in 0..variant.n as usize {
                    if i > 0 {
                        out.put(b", ");
                    }
                    let field = variant.field(i);
                    write(field, p, true, out, pos);
                    p = p.add(field.words);
                }
                out.put(b")");
            }
            _ => fail::fatal(b"internal error: text of a value without a type"),
        }
    }
}
