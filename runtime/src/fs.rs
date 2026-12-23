//! Files and directories.
//!
//! Every operation takes a `jail` and a path. The jail is the list of
//! directories a file system was restricted to with `Fs.sub`, outermost
//! first; it is empty for the file system `main` is given, whose paths
//! mean what they mean to the system. With a jail, the path is looked up
//! beneath its last directory, each directory beneath the one before, and
//! no symbolic link leads out (`src/beneath.rs`, SPEC 14.6). The interpreter
//! does the same with the same code.

use crate::alloc::{self, Buf};
use crate::io::{self, ERRNO, note};
use crate::list;
use crate::obj::{Desc, List, Str, tarn_decref};
use crate::os::{self, within};
use crate::strs;

/// A path as the system wants it and, for a restricted file system, the
/// open directory it is looked up beneath.
struct Place {
    dir: Option<i32>,
    path: *mut u8,
    /// Where the directories are part of the path (AetherOS): the path is
    /// the directory of a restricted file system itself. Its name is not
    /// in it, so it is neither read, written, made nor removed through it.
    itself: bool,
}

fn root(jail: &List, i: usize) -> &Str {
    unsafe { &*(*jail.items.add(i) as *const Str) }
}

/// Opens the directories of the jail, one beneath the other. A text with a
/// zero byte in it names nothing: the error number is 5.
#[cfg(not(feature = "aetheros"))]
fn place(jail: &List, path: &Str) -> Result<Place, isize> {
    let mut dir: Option<i32> = None;
    for i in 0..jail.len {
        let Some(p) = strs::c_string(root(jail, i)) else {
            if let Some(d) = dir {
                within::close(d);
            }
            return Err(-5);
        };
        let fd = unsafe {
            match dir {
                None => within::first(p),
                Some(d) => within::inner(d, p),
            }
        };
        alloc::free(p);
        if fd < 0 {
            return Err(fd);
        }
        dir = Some(fd as i32);
    }
    match strs::c_string(path) {
        Some(path) => Ok(Place {
            dir,
            path,
            itself: false,
        }),
        None => {
            if let Some(d) = dir {
                within::close(d);
            }
            Err(-5)
        }
    }
}

/// AetherOS has no symbolic links. The library lets no path climb out of
/// its directory as it is written, and nothing else could lead out, so the
/// directories and the path are joined to one path. As on Linux, where the
/// directory is opened first, it must be there and be a directory.
#[cfg(feature = "aetheros")]
fn place(jail: &List, path: &Str) -> Result<Place, isize> {
    let mut joined = Buf::new(0);
    let add = |joined: &mut Buf, text: &[u8]| {
        if text.contains(&0) {
            return false;
        }
        if joined.len > 0 && !text.is_empty() {
            joined.push(b"/");
        }
        joined.push(text);
        true
    };
    for i in 0..jail.len {
        if !add(&mut joined, root(jail, i).bytes()) {
            joined.discard();
            return Err(-5);
        }
    }
    if jail.len > 0 {
        joined.push(&[0]);
        let mode = os::mode_of(joined.ptr, true);
        joined.len -= 1;
        let error = if mode < 0 {
            mode
        } else if mode & 0o170000 != 0o040000 {
            -20
        } else {
            0
        };
        if error != 0 {
            joined.discard();
            return Err(error);
        }
    }
    if !add(&mut joined, path.bytes()) {
        joined.discard();
        return Err(-5);
    }
    joined.push(&[0]);
    Ok(Place {
        dir: None,
        path: joined.ptr,
        itself: jail.len > 0 && path.len == 0,
    })
}

/// Runs `f` with the place a path stands for. If there is none, the error
/// number is set and `otherwise` is the result.
fn with_place<R>(
    jail: &List,
    path: &Str,
    otherwise: impl FnOnce() -> R,
    f: impl FnOnce(&Place) -> R,
) -> R {
    match place(jail, path) {
        Ok(place) => {
            let result = f(&place);
            if let Some(dir) = place.dir {
                within::close(dir);
            }
            alloc::free(place.path);
            result
        }
        Err(e) => {
            note(e);
            otherwise()
        }
    }
}

impl Place {
    fn open(&self, flags: usize, mode: usize) -> isize {
        match self.dir {
            None => os::open(self.path, flags, mode),
            Some(dir) => unsafe { within::open(dir, self.path, flags, mode) },
        }
    }
}

fn empty() -> *mut Str {
    strs::from_bytes(b"")
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_read(jail: &List, path: &Str) -> *mut Str {
    with_place(jail, path, empty, |place| {
        if place.itself {
            note(-21);
            return empty();
        }
        // O_RDONLY | O_CLOEXEC
        let fd = note(place.open(0o2000000, 0));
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
pub extern "C" fn tarn_fs_write(jail: &List, path: &Str, data: &Str, append: i64) {
    with_place(
        jail,
        path,
        || (),
        |place| {
            if place.itself {
                note(-21);
                return;
            }
            // O_WRONLY | O_CREAT | O_CLOEXEC, then O_APPEND or O_TRUNC
            let flags = 0o1 | 0o100 | 0o2000000 | if append != 0 { 0o2000 } else { 0o1000 };
            let fd = note(place.open(flags, 0o666));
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
pub extern "C" fn tarn_fs_kind(jail: &List, path: &Str) -> i64 {
    let saved = ERRNO.get();
    let kind = with_place(
        jail,
        path,
        || 0,
        |place| match place.dir {
            Some(dir) => unsafe { within::kind(dir, place.path) },
            None if place.itself => 2,
            None => {
                let mode = os::mode_of(place.path, true);
                if mode < 0 {
                    0
                } else if mode & 0o170000 == 0o040000 {
                    2
                } else {
                    1
                }
            }
        },
    );
    // Asking is not an operation that can fail.
    ERRNO.set(saved);
    kind
}

/// The names in a directory, in the order the system gives them.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_list(desc: *const Desc, jail: &List, path: &Str) -> *mut List {
    let names = io::string_list(desc);
    let mut each = |name: &[u8]| {
        let s = strs::from_bytes(name);
        list::tarn_list_push(unsafe { &mut *names }, s as i64);
        tarn_decref(s as u64);
    };
    with_place(
        jail,
        path,
        || (),
        |place| {
            note(match place.dir {
                None => os::list(place.path, &mut each),
                Some(_) => {
                    // O_RDONLY | O_DIRECTORY | O_CLOEXEC
                    let fd = place.open(0o200000 | 0o2000000, 0);
                    if fd < 0 {
                        fd
                    } else {
                        let result = unsafe { within::names(fd as i32, &mut each) };
                        os::close(fd as i32);
                        result
                    }
                }
            });
        },
    );
    names
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_mkdir(jail: &List, path: &Str) {
    with_place(
        jail,
        path,
        || (),
        |place| {
            note(match place.dir {
                None if place.itself => -17,
                None => os::mkdir(place.path, 0o777),
                Some(dir) => unsafe { within::make_dir(dir, place.path, 0o777) },
            });
        },
    )
}

/// Removes a file or an empty directory.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_fs_remove(jail: &List, path: &Str) {
    with_place(
        jail,
        path,
        || (),
        |place| {
            if let Some(dir) = place.dir {
                note(unsafe { within::remove(dir, place.path) });
                return;
            }
            // As in `within::remove`.
            if place.itself {
                note(-13);
                return;
            }
            let mode = note(os::mode_of(place.path, false));
            if mode < 0 {
                return;
            }
            if mode & 0o170000 == 0o040000 {
                note(os::rmdir(place.path));
            } else {
                note(os::unlink(place.path));
            }
        },
    )
}
