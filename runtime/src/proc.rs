//! Running other programs.

use crate::alloc::{self, Buf};
use crate::global::Global;
use crate::io::{self, ERRNO};
use crate::obj::{List, Str, tarn_decref, tarn_incref};
use crate::os;
use crate::strs;

static OUT: Global<*mut Str> = Global::new(core::ptr::null_mut());
static ERR: Global<*mut Str> = Global::new(core::ptr::null_mut());

fn keep(slot: &Global<*mut Str>, s: *mut Str) {
    let old = slot.get();
    if !old.is_null() {
        tarn_decref(old as u64);
    }
    slot.set(s);
}

fn kept(slot: &Global<*mut Str>) -> *mut Str {
    if slot.get().is_null() {
        slot.set(strs::from_bytes(b""));
    }
    tarn_incref(slot.get() as u64);
    slot.get()
}

/// What the last program wrote to its standard output.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_proc_out() -> *mut Str {
    kept(&OUT)
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_proc_err() -> *mut Str {
    kept(&ERR)
}

/// Releases what the last program wrote, so that it is not counted as
/// still alive at exit.
pub fn forget() {
    keep(&OUT, core::ptr::null_mut());
    keep(&ERR, core::ptr::null_mut());
}

/// Runs a program to its end, keeping what it writes. Returns its exit
/// status, or -1 with the error number set if it could not be started.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_proc_run(program: &Str, args: &List) -> i64 {
    ERRNO.set(0);
    forget();
    io::flush();
    let failed = |errno: isize| {
        ERRNO.set(errno as i64);
        -1
    };
    let name = program.bytes();
    if name.is_empty() {
        return failed(2);
    }
    if name.contains(&0) {
        return failed(5);
    }
    unsafe {
        // argv: the name, the arguments, a null.
        let argv = alloc::alloc((args.len + 2) * 8) as *mut *const u8;
        let Some(first) = strs::c_string(program) else {
            return failed(2);
        };
        *argv = first;
        for i in 0..args.len {
            let Some(arg) = strs::c_string(&*(*args.items.add(i) as *const Str)) else {
                return failed(5); // as the interpreter reports it
            };
            *argv.add(i + 1) = arg;
        }
        *argv.add(args.len + 1) = core::ptr::null();

        let mut out_buf = Buf::new(strs::HEAD);
        let mut err_buf = Buf::new(strs::HEAD);
        let result = os::run(name, argv as *const *const u8, &mut out_buf, &mut err_buf);
        for i in 0..args.len + 1 {
            alloc::free(*argv.add(i) as *mut u8);
        }
        alloc::free(argv as *mut u8);
        match result {
            Ok(status) => {
                keep(&OUT, strs::finish(out_buf));
                keep(&ERR, strs::finish(err_buf));
                status
            }
            Err(errno) => {
                out_buf.discard();
                err_buf.discard();
                failed(errno)
            }
        }
    }
}
