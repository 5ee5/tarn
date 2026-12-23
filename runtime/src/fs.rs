//! Files and directories.

use crate::alloc::{self, Buf};
use crate::io::{self, ERRNO, note};
use crate::list;
use crate::obj::{Desc, List, Str, tarn_decref};
use crate::os;
use crate::strs;

/// Runs `f` with the path as the system wants it. A path with a zero byte
/// in it cannot exist: the error number becomes 5 and `otherwise` is the
/// result.
fn with_path<R>(path: &Str, otherwise: impl FnOnce() -> R, f: impl FnOnce(*const u8) -> R) -> R {
    match strs::c_string(path) {
        Some(p) => {
            let result = f(p);
            alloc::free(p);
            result
        }
        None => {
            ERRNO.set(5);
            otherwise()
        }
    }
}

fn empty() -> *mut Str {
    strs::from_bytes(b"")
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_read(path: &Str) -> *mut Str {
    with_path(path, empty, |p| {
        // O_RDONLY | O_CLOEXEC
        let fd = note(os::open(p, 0o2000000, 0));
        if fd < 0 {
            return empty();
        }
        let mut out = Buf::new(strs::HEAD);
        let mut chunk = [0u8; 8192];
        loop {
            let n = note(os::read(fd as i32, &mut chunk));
            if n < 0 {
                os::close(fd as i32);
                out.discard();
                return empty();
            }
            if n == 0 {
                break;
            }
            out.push(&chunk[..n as usize]);
        }
        os::close(fd as i32);
        strs::finish(out)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_write(path: &Str, data: &Str, append: i64) {
    with_path(
        path,
        || (),
        |p| {
            // O_WRONLY | O_CREAT | O_CLOEXEC, then O_APPEND or O_TRUNC
            let flags = 0o1 | 0o100 | 0o2000000 | if append != 0 { 0o2000 } else { 0o1000 };
            let fd = note(os::open(p, flags, 0o666));
            if fd < 0 {
                return;
            }
            note(os::write_all(fd as i32, data.bytes()));
            os::close(fd as i32);
        },
    )
}

/// 0: nothing there, 1: a file, 2: a directory.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_kind(path: &Str) -> i64 {
    let saved = ERRNO.get();
    let kind = with_path(
        path,
        || 0,
        |p| {
            let mode = os::mode_of(p, true);
            if mode < 0 {
                0
            } else if mode & 0o170000 == 0o040000 {
                2
            } else {
                1
            }
        },
    );
    // Asking is not an operation that can fail.
    ERRNO.set(saved);
    kind
}

/// The names in a directory, in the order the system gives them.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_list(desc: *const Desc, path: &Str) -> *mut List {
    let names = io::string_list(desc);
    with_path(
        path,
        || (),
        |p| {
            note(os::list(p, &mut |name| {
                let s = strs::from_bytes(name);
                list::tarn_list_push(unsafe { &mut *names }, s as i64);
                tarn_decref(s as u64);
            }));
        },
    );
    names
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_mkdir(path: &Str) {
    with_path(
        path,
        || (),
        |p| {
            note(os::mkdir(p, 0o777));
        },
    )
}

/// Removes a file or an empty directory.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_remove(path: &Str) {
    with_path(
        path,
        || (),
        |p| {
            let mode = note(os::mode_of(p, false));
            if mode < 0 {
                return;
            }
            if mode & 0o170000 == 0o040000 {
                note(os::rmdir(p));
            } else {
                note(os::unlink(p));
            }
        },
    )
}
