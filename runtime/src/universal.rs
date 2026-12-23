//! The universal operations (SPEC 10): equality, ordering, hashing and text
//! for a value of any type, driven by the type's descriptor.
//!
//! These mirror `equal`, `compare`, `hash` and `write_text` of the
//! interpreter line by line; the two must agree on every value.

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

unsafe fn slots(v: u64, offset: usize) -> *const u64 {
    unsafe { (v as *const u8).add(offset) as *const u64 }
}

unsafe fn tag(v: u64) -> u64 {
    if v < FIRST_POINTER {
        v
    } else {
        unsafe { *slots(v, FIELDS) }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_eq(desc: &Desc, a: u64, b: u64, pos: u64) -> i64 {
    unsafe { eq(desc, a, b, pos) as i64 }
}

unsafe fn eq(desc: &Desc, a: u64, b: u64, pos: u64) -> bool {
    unsafe {
        match desc.kind {
            INT | BOOL | UNIT | NEVER => a == b,
            FLOAT => f64::from_bits(a) == f64::from_bits(b),
            STR => (*(a as *const Str)).bytes() == (*(b as *const Str)).bytes(),
            // Functions are equal only if they are the same object.
            FN => a == b,
            LIST => {
                check_stack(pos);
                let (x, y) = (a as *const List, b as *const List);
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
                    if !eq(
                        elem,
                        *(*x).items.add(i) as u64,
                        *(*y).items.add(i) as u64,
                        pos,
                    ) {
                        return false;
                    }
                    i += 1;
                }
                true
            }
            TUPLE | STRUCT => {
                check_stack(pos);
                if !desc.hooks.is_null() {
                    return in_library(pos, || ((*desc.hooks).eq)(a as i64, b as i64) != 0);
                }
                for i in 0..desc.n as usize {
                    if !eq(
                        desc.field(i),
                        *slots(a, FIELDS).add(i),
                        *slots(b, FIELDS).add(i),
                        pos,
                    ) {
                        return false;
                    }
                }
                true
            }
            ENUM => {
                let t = tag(a);
                if t != tag(b) {
                    return false;
                }
                if a < FIRST_POINTER {
                    return true;
                }
                check_stack(pos);
                let variant = desc.variant(t as usize);
                for i in 0..variant.n as usize {
                    if !eq(
                        variant.field(i),
                        *slots(a, ENUM_FIELDS).add(i),
                        *slots(b, ENUM_FIELDS).add(i),
                        pos,
                    ) {
                        return false;
                    }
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
    unsafe { same(desc, a, b, pos) as i64 }
}

unsafe fn same(desc: &Desc, a: u64, b: u64, pos: u64) -> bool {
    unsafe {
        match desc.kind {
            STR => (*(a as *const Str)).bytes() == (*(b as *const Str)).bytes(),
            TUPLE => {
                check_stack(pos);
                for i in 0..desc.n as usize {
                    if !same(
                        desc.field(i),
                        *slots(a, FIELDS).add(i),
                        *slots(b, FIELDS).add(i),
                        pos,
                    ) {
                        return false;
                    }
                }
                true
            }
            ENUM => {
                let t = tag(a);
                if t != tag(b) {
                    return false;
                }
                if a < FIRST_POINTER {
                    return true;
                }
                check_stack(pos);
                let variant = desc.variant(t as usize);
                for i in 0..variant.n as usize {
                    if !same(
                        variant.field(i),
                        *slots(a, ENUM_FIELDS).add(i),
                        *slots(b, ENUM_FIELDS).add(i),
                        pos,
                    ) {
                        return false;
                    }
                }
                true
            }
            // Numbers by their bits, floats too; lists, structs and
            // functions are objects.
            _ => a == b,
        }
    }
}

/// -1, 0 or 1. Inside a structure a NaN counts as equal to everything.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_cmp(desc: &Desc, a: u64, b: u64, pos: u64) -> i64 {
    unsafe { cmp(desc, a, b, pos) as i64 }
}

unsafe fn cmp(desc: &Desc, a: u64, b: u64, pos: u64) -> Ordering {
    unsafe {
        match desc.kind {
            INT => (a as i64).cmp(&(b as i64)),
            BOOL | UNIT | NEVER => a.cmp(&b),
            FLOAT => f64::from_bits(a)
                .partial_cmp(&f64::from_bits(b))
                .unwrap_or(Ordering::Equal),
            STR => (*(a as *const Str))
                .bytes()
                .cmp((*(b as *const Str)).bytes()),
            FN => fail::fail(pos, b"functions cannot be ordered"),
            LIST => {
                check_stack(pos);
                let (x, y) = (a as *const List, b as *const List);
                let elem = desc.elem();
                let mut i = 0;
                loop {
                    match (i < (*x).len, i < (*y).len) {
                        (true, true) => {
                            let order = cmp(
                                elem,
                                *(*x).items.add(i) as u64,
                                *(*y).items.add(i) as u64,
                                pos,
                            );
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
                for i in 0..desc.n as usize {
                    let order = cmp(
                        desc.field(i),
                        *slots(a, FIELDS).add(i),
                        *slots(b, FIELDS).add(i),
                        pos,
                    );
                    if order != Ordering::Equal {
                        return order;
                    }
                }
                Ordering::Equal
            }
            ENUM => {
                let (t, u) = (tag(a), tag(b));
                if t != u {
                    return t.cmp(&u);
                }
                if a < FIRST_POINTER {
                    return Ordering::Equal;
                }
                check_stack(pos);
                let variant = desc.variant(t as usize);
                for i in 0..variant.n as usize {
                    let order = cmp(
                        variant.field(i),
                        *slots(a, ENUM_FIELDS).add(i),
                        *slots(b, ENUM_FIELDS).add(i),
                        pos,
                    );
                    if order != Ordering::Equal {
                        return order;
                    }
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
    unsafe { hash(desc, v, pos) }
}

unsafe fn hash(desc: &Desc, v: u64, pos: u64) -> u64 {
    unsafe {
        match desc.kind {
            UNIT | NEVER => SEED,
            INT | BOOL => mix(SEED, v),
            // 0.0 and -0.0 are equal and must hash alike.
            FLOAT => mix(SEED, if f64::from_bits(v) == 0.0 { 0 } else { v }),
            STR => {
                let bytes = (*(v as *const Str)).bytes();
                let mut h = SEED;
                for &b in bytes {
                    h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
                }
                mix(h, bytes.len() as u64)
            }
            FN => mix(SEED, v),
            LIST => {
                check_stack(pos);
                let list = v as *const List;
                let elem = desc.elem();
                let mut h = SEED;
                let mut i = 0;
                while i < (*list).len {
                    h = mix(h, hash(elem, *(*list).items.add(i) as u64, pos));
                    i += 1;
                }
                mix(h, i as u64)
            }
            TUPLE | STRUCT => {
                check_stack(pos);
                if !desc.hooks.is_null() {
                    return in_library(pos, || ((*desc.hooks).hash)(v as i64)) as u64;
                }
                let mut h = SEED;
                for i in 0..desc.n as usize {
                    h = mix(h, hash(desc.field(i), *slots(v, FIELDS).add(i), pos));
                }
                h
            }
            ENUM => {
                let t = tag(v);
                let mut h = mix(SEED, t + 1);
                if v < FIRST_POINTER {
                    return h;
                }
                check_stack(pos);
                let variant = desc.variant(t as usize);
                for i in 0..variant.n as usize {
                    h = mix(
                        h,
                        hash(variant.field(i), *slots(v, ENUM_FIELDS).add(i), pos),
                    );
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
    let mut out = Buf::new(strs::HEAD);
    unsafe {
        write(desc, v, quoted != 0, &mut out, pos);
    }
    strs::finish(out)
}

unsafe fn write(desc: &Desc, v: u64, quoted: bool, out: &mut Buf, pos: u64) {
    unsafe {
        match desc.kind {
            UNIT | NEVER => out.put(b"()"),
            INT => text::int(v as i64, out),
            FLOAT => text::float(f64::from_bits(v), out),
            BOOL => out.put(if v != 0 { b"true" } else { b"false" }),
            STR => {
                let bytes = (*(v as *const Str)).bytes();
                if quoted {
                    text::quoted(bytes, out);
                } else {
                    out.put(bytes);
                }
            }
            FN => out.put(b"<fn>"),
            LIST => {
                check_stack(pos);
                let list = v as *const List;
                let elem = desc.elem();
                out.put(b"[");
                let mut i = 0;
                while i < (*list).len {
                    if i > 0 {
                        out.put(b", ");
                    }
                    write(elem, *(*list).items.add(i) as u64, true, out, pos);
                    i += 1;
                }
                out.put(b"]");
            }
            TUPLE => {
                check_stack(pos);
                out.put(b"(");
                for i in 0..desc.n as usize {
                    if i > 0 {
                        out.put(b", ");
                    }
                    write(desc.field(i), *slots(v, FIELDS).add(i), true, out, pos);
                }
                out.put(b")");
            }
            STRUCT => {
                check_stack(pos);
                if !desc.hooks.is_null() {
                    let s = in_library(pos, || ((*desc.hooks).text)(v as i64)) as *mut Str;
                    out.put((*s).bytes());
                    tarn_decref(s as u64);
                    return;
                }
                out.put((*desc.name).bytes());
                out.put(b"(");
                for i in 0..desc.n as usize {
                    if i > 0 {
                        out.put(b", ");
                    }
                    out.put(desc.field_name(i).bytes());
                    out.put(b": ");
                    write(desc.field(i), *slots(v, FIELDS).add(i), true, out, pos);
                }
                out.put(b")");
            }
            ENUM => {
                let variant = desc.variant(tag(v) as usize);
                out.put((*variant.name).bytes());
                if v < FIRST_POINTER {
                    return;
                }
                check_stack(pos);
                out.put(b"(");
                for i in 0..variant.n as usize {
                    if i > 0 {
                        out.put(b", ");
                    }
                    write(
                        variant.field(i),
                        *slots(v, ENUM_FIELDS).add(i),
                        true,
                        out,
                        pos,
                    );
                }
                out.put(b")");
            }
            _ => fail::fatal(b"internal error: text of a value without a type"),
        }
    }
}
