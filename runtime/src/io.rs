//! Standard streams, the error number, the clock, arguments, environment.

use crate::global::Global;
use crate::list;
use crate::obj::{Desc, List, Str};
use crate::os;
use crate::strs;

const OUT_SIZE: usize = 1 << 16;

static OUT: Global<[u8; OUT_SIZE]> = Global::new([0; OUT_SIZE]);
static OUT_LEN: Global<usize> = Global::new(0);

/// 0, or the system's error number for the last operation that sets it.
pub static ERRNO: Global<i64> = Global::new(0);

pub static ARGC: Global<usize> = Global::new(0);
pub static ARGV: Global<*const *const u8> = Global::new(core::ptr::null());
pub static ENVP: Global<*const *const u8> = Global::new(core::ptr::null());

/// Records the outcome of a system call and passes it on.
pub fn note(result: isize) -> isize {
    ERRNO.set(if result < 0 { -result as i64 } else { 0 });
    result
}

pub fn flush() {
    let len = OUT_LEN.get();
    if len > 0 {
        OUT_LEN.set(0);
        os::write_all(1, unsafe {
            core::slice::from_raw_parts(OUT.ptr() as *const u8, len)
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_sys_write(fd: i64, text: &Str) {
    let bytes = text.bytes();
    match fd {
        1 => {
            if OUT_LEN.get() + bytes.len() > OUT_SIZE {
                flush();
            }
            if bytes.len() >= OUT_SIZE {
                os::write_all(1, bytes);
                return;
            }
            let len = OUT_LEN.get();
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    (OUT.ptr() as *mut u8).add(len),
                    bytes.len(),
                );
            }
            OUT_LEN.set(len + bytes.len());
        }
        2 => {
            os::write_all(2, bytes);
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_sys_flush() {
    flush();
}

/// The next piece of standard input; empty at the end.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_sys_read() -> *mut Str {
    flush();
    let s = strs::with_len(OUT_SIZE);
    let buf = unsafe { core::slice::from_raw_parts_mut(strs::data(s), OUT_SIZE) };
    let n = note(os::read(0, buf));
    unsafe {
        (*s).len = n.max(0) as usize;
    }
    s
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_sys_errno() -> i64 {
    ERRNO.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_clock_now() -> i64 {
    os::now_ms()
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_clock_sleep(ms: i64) {
    flush();
    os::sleep_ms(ms.max(0));
}

pub unsafe fn c_len(p: *const u8) -> usize {
    let mut n = 0;
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
    }
    n
}

pub unsafe fn c_bytes<'a>(p: *const u8) -> &'a [u8] {
    unsafe { core::slice::from_raw_parts(p, c_len(p)) }
}

/// The number of arguments after the program's name.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_arg_count() -> i64 {
    ARGC.get()
        .saturating_sub(1 + crate::start::SKIPPED_ARGS.get()) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_arg_at(index: i64) -> *mut Str {
    if index < 0 || index >= tarn_arg_count() {
        return strs::from_bytes(b"");
    }
    unsafe {
        let p = *ARGV
            .get()
            .add(index as usize + 1 + crate::start::SKIPPED_ARGS.get());
        strs::from_bytes(c_bytes(p))
    }
}

/// The value of an environment variable; sets the error number to 2 if
/// there is none.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_env_get(name: &Str) -> *mut Str {
    ERRNO.set(0);
    if let Some(value) = env(name.bytes()) {
        return strs::from_bytes(value);
    }
    ERRNO.set(2);
    strs::from_bytes(b"")
}

pub fn env(name: &[u8]) -> Option<&'static [u8]> {
    // A name with `=` or a zero byte in it is no variable's name.
    if name.is_empty() || name.contains(&b'=') || name.contains(&0) {
        return None;
    }
    unsafe {
        let mut p = ENVP.get();
        if p.is_null() {
            return None;
        }
        while !(*p).is_null() {
            let entry = c_bytes(*p);
            if entry.len() > name.len() && &entry[..name.len()] == name && entry[name.len()] == b'='
            {
                return Some(&entry[name.len() + 1..]);
            }
            p = p.add(1);
        }
    }
    None
}

/// A list of strings from byte slices. `desc` is the list's descriptor.
pub fn string_list(desc: *const Desc) -> *mut List {
    list::tarn_list_new(desc, 0)
}
