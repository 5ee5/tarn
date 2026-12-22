//! Strings.

use crate::alloc::Buf;
use crate::obj::{self, List, Str};
use crate::text;

/// Bytes before the text of a string: header and length.
pub const HEAD: usize = 24;

/// A new string with room for `len` bytes, which the caller fills in.
pub fn with_len(len: usize) -> *mut Str {
    let s = obj::new(core::ptr::null(), HEAD + len) as *mut Str;
    unsafe {
        (*s).len = len;
    }
    s
}

pub fn from_bytes(bytes: &[u8]) -> *mut Str {
    let s = with_len(bytes.len());
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), data(s), bytes.len());
    }
    s
}

pub fn data(s: *mut Str) -> *mut u8 {
    unsafe { (s as *mut u8).add(HEAD) }
}

/// Turns a buffer made with `Buf::new(HEAD)` into a string, without copying.
pub fn finish(buf: Buf) -> *mut Str {
    let s = buf.ptr as *mut Str;
    unsafe {
        (*s).head.rc = 1;
        (*s).head.desc = core::ptr::null();
        (*s).len = buf.len - HEAD;
    }
    obj::LIVE.set(obj::LIVE.get() + 1);
    s
}

/// The text with a zero byte after it, for the system; `None` if the text
/// itself contains one. Free the block when done.
pub fn c_string(s: &Str) -> Option<*mut u8> {
    let bytes = s.bytes();
    if bytes.contains(&0) {
        return None;
    }
    let p = crate::alloc::alloc(bytes.len() + 1);
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        *p.add(bytes.len()) = 0;
    }
    Some(p)
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_str_eq(a: &Str, b: &Str) -> i64 {
    (a.bytes() == b.bytes()) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_str_cmp(a: &Str, b: &Str) -> i64 {
    a.bytes().cmp(b.bytes()) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_str_concat(a: &Str, b: &Str) -> *mut Str {
    let s = with_len(a.len + b.len);
    unsafe {
        core::ptr::copy_nonoverlapping(a.bytes().as_ptr(), data(s), a.len);
        core::ptr::copy_nonoverlapping(b.bytes().as_ptr(), data(s).add(a.len), b.len);
    }
    s
}

/// Joins `n` strings whose pointers are at `parts`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_str_concat_n(parts: *const *const Str, n: usize) -> *mut Str {
    unsafe {
        let parts = core::slice::from_raw_parts(parts, n);
        let len = parts.iter().map(|p| (**p).len).sum();
        let s = with_len(len);
        let mut at = data(s);
        for p in parts {
            let bytes = (**p).bytes();
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
            at = at.add(bytes.len());
        }
        s
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_str_concat_all(parts: &List) -> *mut Str {
    unsafe { tarn_str_concat_n(parts.items as *const *const Str, parts.len) }
}

/// Bytes `start..end`, both clamped to the string.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_str_sub(s: &Str, start: i64, end: i64) -> *mut Str {
    let end = (end.max(0) as usize).min(s.len);
    let start = (start.max(0) as usize).min(end);
    from_bytes(&s.bytes()[start..end])
}

/// A string from a list of byte values; each is cut to its low 8 bits.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_str_pack(bytes: &List) -> *mut Str {
    let s = with_len(bytes.len);
    unsafe {
        for i in 0..bytes.len {
            *data(s).add(i) = *bytes.items.add(i) as u8;
        }
    }
    s
}

/// The position of `part` in `s` at or after `start`, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_str_find(s: &Str, part: &Str, start: i64) -> i64 {
    let (s, part) = (s.bytes(), part.bytes());
    let start = start.max(0) as usize;
    if start > s.len() {
        return -1;
    }
    if part.is_empty() {
        return start as i64;
    }
    if part.len() > s.len() - start {
        return -1;
    }
    let first = part[0];
    let last = s.len() - part.len();
    let mut i = start;
    while i <= last {
        if s[i] == first && &s[i..i + part.len()] == part {
            return i as i64;
        }
        i += 1;
    }
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_str_parse_float(s: &Str) -> u64 {
    text::parse_float(s.bytes()).to_bits()
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_float_fixed(value: u64, digits: i64) -> *mut Str {
    let mut out = Buf::new(HEAD);
    text::fixed(
        f64::from_bits(value),
        digits.clamp(0, 30) as usize,
        &mut out,
    );
    finish(out)
}
