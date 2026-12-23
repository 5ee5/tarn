//! Files beneath a directory, on Linux: what `Fs.sub` stands on (SPEC 14.6).
//!
//! A file system made by `Fs.sub` reaches only what lies in its directory,
//! whatever the symbolic links in there say. Looking at a path first and
//! opening it afterwards would leave a moment in between in which a link
//! can be put in its place, so nothing is looked at here. The directory is
//! opened, and every path is resolved from that descriptor by the kernel
//! itself, with `openat2` and `RESOLVE_BENEATH`: a step that would leave the
//! directory (a `..`, a link with a target outside, any absolute link) ends
//! the call with `EXDEV`. An operation on a name (make a directory, remove)
//! opens the directory that holds the name in this way and then works on
//! the name in it, which is one step and follows no link.
//!
//! The kernel can only tell inside from outside at a `..` if nothing was
//! renamed while it walked, anywhere on the machine, and answers `EAGAIN`
//! when something was. A link that stays inside may be written with `..`,
//! so the walk is tried again, many times: see [`TRIES`].
//!
//! This file is compiled into the interpreter and into the runtime library
//! of native programs (`#[path]`), so the two cannot disagree. It uses
//! `core` only and makes its system calls itself. Paths end in a zero byte;
//! results are a number that is not negative, or a negated error number.
//! `openat2` came with Linux 5.6; on an older kernel every call here fails
//! with `ENOSYS`, and nothing is tried instead.

use core::arch::asm;

const EAGAIN: isize = 11;
const EACCES: isize = 13;
const EEXIST: isize = 17;
const EXDEV: isize = 18;
const ELOOP: isize = 40;

/// How often a walk that the kernel gave up with `EAGAIN` is tried again.
/// Each try fails only if a rename happened during it. Measured with four
/// processes that do nothing but rename, a walk through 20 `..` succeeds
/// about once in 37 tries and one through 500 `..` once in 770, so that
/// this many tries all fail is not something that happens; and if the
/// kernel should answer so for another reason, the loop still ends.
const TRIES: usize = 100_000;

const AT_FDCWD: isize = -100;
const AT_SYMLINK_NOFOLLOW: usize = 0x100;
const AT_REMOVEDIR: usize = 0x200;
const AT_EMPTY_PATH: usize = 0x1000;

pub const O_RDONLY: usize = 0;
pub const O_WRONLY: usize = 0o1;
pub const O_CREAT: usize = 0o100;
pub const O_TRUNC: usize = 0o1000;
pub const O_APPEND: usize = 0o2000;
pub const O_DIRECTORY: usize = 0o200000;
pub const O_CLOEXEC: usize = 0o2000000;
const O_PATH: usize = 0o10000000;

const S_IFMT: u64 = 0o170000;
const S_IFDIR: u64 = 0o040000;

/// No step of the way may leave the directory the walk started in.
const RESOLVE_BENEATH: u64 = 0x08;
/// Nor go through the links of `/proc` that lead anywhere at all.
const RESOLVE_NO_MAGICLINKS: u64 = 0x02;

#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

unsafe fn syscall(nr: usize, a: usize, b: usize, c: usize, d: usize) -> isize {
    let ret: isize;
    // SAFETY: the caller passes arguments that are valid for the call.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr as isize => ret,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

pub fn close(fd: i32) {
    unsafe {
        syscall(3, fd as usize, 0, 0, 0);
    }
}

/// Opens the directory that the first `sub` of a chain names. It is named
/// by a file system that is not restricted, so the path is taken as any
/// path is, links and all. The descriptor is only a place to start from.
///
/// # Safety
///
/// `path` points to bytes that end in a zero byte.
pub unsafe fn first(path: *const u8) -> isize {
    let flags = O_PATH | O_DIRECTORY | O_CLOEXEC;
    unsafe { syscall(257, AT_FDCWD as usize, path as usize, flags, 0) }
}

/// Opens the directory that a further `sub` names, beneath `dir`, and
/// closes `dir`.
///
/// # Safety
///
/// `path` points to bytes that end in a zero byte. `dir` is an open
/// descriptor that the caller gives up.
pub unsafe fn inner(dir: i32, path: *const u8) -> isize {
    let fd = unsafe { open(dir, path, O_PATH | O_DIRECTORY | O_CLOEXEC, 0) };
    close(dir);
    fd
}

/// Opens `path` beneath `dir`; the empty path is `dir` itself.
///
/// # Safety
///
/// `path` points to bytes that end in a zero byte.
pub unsafe fn open(dir: i32, path: *const u8, flags: usize, mode: usize) -> isize {
    let path = if unsafe { *path } == 0 {
        c".".as_ptr() as *const u8
    } else {
        path
    };
    let fd = unsafe {
        walk(
            dir,
            path,
            flags,
            mode,
            RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS,
        )
    };
    if fd != -ELOOP {
        return fd;
    }
    // Too many links, or a link of `/proc` that leads anywhere at all,
    // which the second flag refuses with the same number. The first flag
    // alone says which: it refuses such a link as one that leaves. This
    // second walk only asks; it opens nothing that could be read or
    // written, and makes nothing.
    let asked = unsafe { walk(dir, path, O_PATH | O_CLOEXEC, 0, RESOLVE_BENEATH) };
    if asked >= 0 {
        close(asked as i32);
    }
    if asked == -EXDEV { -EXDEV } else { -ELOOP }
}

/// One `openat2`, tried again for as long as the kernel asks for it.
unsafe fn walk(dir: i32, path: *const u8, flags: usize, mode: usize, resolve: u64) -> isize {
    let how = OpenHow {
        flags: flags as u64,
        mode: mode as u64,
        resolve,
    };
    for _ in 0..TRIES {
        let fd = unsafe {
            syscall(
                437,
                dir as usize,
                path as usize,
                &how as *const OpenHow as usize,
                core::mem::size_of::<OpenHow>(),
            )
        };
        if fd != -EAGAIN {
            return fd;
        }
    }
    -EAGAIN
}

/// Whether paths can be looked up beneath `dir` at all: 0, or the negated
/// error number, which is `ENOSYS` on a system without `openat2`. For the
/// operations that are answered without a lookup.
unsafe fn usable(dir: i32) -> isize {
    let fd = unsafe { open(dir, c"".as_ptr() as *const u8, O_PATH | O_CLOEXEC, 0) };
    if fd < 0 {
        return fd;
    }
    close(fd as i32);
    0
}

/// The `st_mode` of what a descriptor stands for.
unsafe fn mode_of(fd: i32, name: *const u8, flags: usize) -> isize {
    let mut st = [0u64; 18];
    let r = unsafe {
        syscall(
            262,
            fd as usize,
            name as usize,
            st.as_mut_ptr() as usize,
            flags,
        )
    };
    if r < 0 {
        return r;
    }
    // st_mode is the 32-bit field at offset 24.
    (st[3] & 0xffff_ffff) as isize
}

/// What is at `path` beneath `dir`. 0: nothing that can be reached, 1: a
/// file, 2: a directory.
///
/// # Safety
///
/// `path` points to bytes that end in a zero byte.
pub unsafe fn kind(dir: i32, path: *const u8) -> i64 {
    let fd = unsafe { open(dir, path, O_PATH | O_CLOEXEC, 0) };
    if fd < 0 {
        return 0;
    }
    let mode = unsafe { mode_of(fd as i32, c"".as_ptr() as *const u8, AT_EMPTY_PATH) };
    close(fd as i32);
    if mode < 0 {
        0
    } else if mode as u64 & S_IFMT == S_IFDIR {
        2
    } else {
        1
    }
}

/// Calls `each` with every name in an open directory, in the order the
/// system gives them. Returns 0, or the negated error number.
///
/// # Safety
///
/// `fd` is a descriptor the caller opened: the system writes to memory of
/// this function only if it is one of a directory.
pub unsafe fn names(fd: i32, each: &mut dyn FnMut(&[u8])) -> isize {
    let mut buf = [0u8; 8192];
    loop {
        let n = unsafe { syscall(217, fd as usize, buf.as_mut_ptr() as usize, buf.len(), 0) };
        if n <= 0 {
            return n;
        }
        let mut at = 0usize;
        while at < n as usize {
            unsafe {
                // struct linux_dirent64: ino 8, off 8, reclen 2, type 1, name
                let entry = buf.as_ptr().add(at);
                let reclen = (entry.add(16) as *const u16).read_unaligned() as usize;
                let name = core::ffi::CStr::from_ptr(entry.add(19) as *const _).to_bytes();
                if name != b"." && name != b".." {
                    each(name);
                }
                at += reclen;
            }
        }
    }
}

/// Cuts a path in two at its last `/` and opens the directory part beneath
/// `dir`. Returns that directory and the name in it.
unsafe fn holder(dir: i32, path: *mut u8) -> (isize, *const u8) {
    unsafe {
        let len = core::ffi::CStr::from_ptr(path as *const _).to_bytes().len();
        let bytes = core::slice::from_raw_parts_mut(path, len);
        let (parent, name) = match bytes.iter().rposition(|b| *b == b'/') {
            Some(slash) => {
                bytes[slash] = 0;
                (path as *const u8, path.add(slash + 1) as *const u8)
            }
            None => (c"".as_ptr() as *const u8, path as *const u8),
        };
        (open(dir, parent, O_PATH | O_DIRECTORY | O_CLOEXEC, 0), name)
    }
}

/// Makes the directory `path` beneath `dir`. The path is written to.
///
/// # Safety
///
/// `path` points to bytes that end in a zero byte and may be written to.
pub unsafe fn make_dir(dir: i32, path: *mut u8, mode: usize) -> isize {
    unsafe {
        if *path == 0 {
            let usable = usable(dir);
            return if usable < 0 { usable } else { -EEXIST };
        }
        let (parent, name) = holder(dir, path);
        if parent < 0 {
            return parent;
        }
        let r = syscall(258, parent as usize, name as usize, mode, 0);
        close(parent as i32);
        r
    }
}

/// Removes the file, the link or the empty directory `path` beneath `dir`.
/// A link is removed, not followed. The path is written to. The directory
/// itself cannot be removed: its name is in a directory outside.
///
/// # Safety
///
/// `path` points to bytes that end in a zero byte and may be written to.
pub unsafe fn remove(dir: i32, path: *mut u8) -> isize {
    unsafe {
        if *path == 0 {
            let usable = usable(dir);
            return if usable < 0 { usable } else { -EACCES };
        }
        let (parent, name) = holder(dir, path);
        if parent < 0 {
            return parent;
        }
        let mode = mode_of(parent as i32, name, AT_SYMLINK_NOFOLLOW);
        let r = if mode < 0 {
            mode
        } else {
            let flags = if mode as u64 & S_IFMT == S_IFDIR {
                AT_REMOVEDIR
            } else {
                0
            };
            syscall(263, parent as usize, name as usize, flags, 0)
        };
        close(parent as i32);
        r
    }
}
