//! AetherOS, through its C library (tinylibc). The same interface as
//! `os.rs`; what the system does not have is made up for here.
//!
//! - There is no call that gives a program memory. The compiler puts an
//!   arena of zeroed memory into the program (`tarn_arena`, as large as
//!   `tarn build --memory` asked for), and pages for the allocator and the
//!   program's stack come out of it.
//! - There is no clock. Time is counted from the start of the program with
//!   the processor's time-stamp counter, whose speed is measured against a
//!   sleep the first time the program asks what time it is.
//! - A program started from here has only its standard output connected to
//!   a pipe; what it writes to standard error goes to the console.
//! - Removing and creating report failure without a reason, so the reason
//!   is worked out afterwards from what is there.

use crate::alloc::Buf;
use crate::global::Global;
use crate::io;
use core::arch::asm;

mod c {
    /// tinylibc's `struct stat`.
    #[repr(C)]
    pub struct Stat {
        pub mode: u16,
        pub nlink: u16,
        pub uid: u32,
        pub gid: u32,
        pub size: u32,
        pub mtime: u32,
    }

    unsafe extern "C" {
        pub fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
        pub fn write(fd: i32, buf: *const u8, n: usize) -> isize;
        pub fn open(path: *const u8, flags: i32, mode: i32) -> i32;
        pub fn close(fd: i32) -> i32;
        pub fn _exit(status: i32) -> !;
        pub fn stat(path: *const u8, buf: *mut Stat) -> i32;
        pub fn listdir(path: *const u8, buf: *mut u8, size: i64) -> i64;
        pub fn mkdir(path: *const u8, mode: i32) -> i32;
        pub fn unlink(path: *const u8) -> i32;
        pub fn rmdir(path: *const u8) -> i32;
        pub fn sleep_ms(ms: i64) -> i32;
        pub fn pipe(fds: *mut i32) -> i32;
        pub fn spawn_io(path: *const u8, argv: *const *const u8, in_fd: i32, out_fd: i32) -> i32;
        pub fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    }
}

const ENOENT: isize = 2;
const E2BIG: isize = 7;
const ENOEXEC: isize = 8;
const EACCES: isize = 13;
const EEXIST: isize = 17;
const ENOTDIR: isize = 20;
const EISDIR: isize = 21;
const EMFILE: isize = 24;
const EPIPE: isize = 32;
const ENAMETOOLONG: isize = 36;
const ENOTEMPTY: isize = 39;

const S_IFMT: isize = 0xf000;
const S_IFDIR: isize = 0x4000;

/// The longest path the system reads, and what it takes of an argument
/// list: so many strings, each so long. More is cut off without a word,
/// so it is refused here.
const PATH_MAX: usize = 511;
const MAX_ARGS: usize = 16;
const MAX_ARG_LEN: usize = 255;

pub fn write(fd: i32, data: &[u8]) -> isize {
    unsafe { c::write(fd, data.as_ptr(), data.len()) }
}

/// Writes everything, or returns the negated error number.
pub fn write_all(fd: i32, mut data: &[u8]) -> isize {
    while !data.is_empty() {
        let n = write(fd, data);
        if n < 0 {
            return n;
        }
        if n == 0 {
            // A pipe that nobody reads any more takes nothing.
            return -EPIPE;
        }
        data = &data[n as usize..];
    }
    0
}

pub fn read(fd: i32, buf: &mut [u8]) -> isize {
    unsafe { c::read(fd, buf.as_mut_ptr(), buf.len()) }
}

/// `path` must end in a zero byte. The flags are Linux's; the ones this
/// system has mean the same here, and the others are dropped.
pub fn open(path: *const u8, flags: usize, mode: usize) -> isize {
    // O_WRONLY | O_RDWR, O_CREAT, O_TRUNC, O_APPEND
    let known = flags & (0o3 | 0o100 | 0o1000 | 0o2000);
    let fd = unsafe { c::open(path, known as i32, mode as i32) as isize };
    if fd == -ENOENT { missing(path) } else { fd }
}

/// Why a path was not found: the system says "no such file" also where a
/// file stands in the place of a directory on the way.
fn missing(path: *const u8) -> isize {
    let bytes = unsafe { io::c_bytes(path) };
    let mut prefix = [0u8; PATH_MAX + 1];
    for (at, byte) in bytes.iter().enumerate().skip(1) {
        if *byte != b'/' || at > PATH_MAX {
            continue;
        }
        prefix[..at].copy_from_slice(&bytes[..at]);
        prefix[at] = 0;
        let mode = stat(prefix.as_ptr());
        if mode < 0 {
            break;
        }
        if mode & S_IFMT != S_IFDIR {
            return -ENOTDIR;
        }
    }
    -ENOENT
}

pub fn close(fd: i32) {
    unsafe {
        c::close(fd);
    }
}

pub fn exit(code: i32) -> ! {
    unsafe { c::_exit(code) }
}

// ---- Memory ----

unsafe extern "C" {
    /// The program's memory and its length in bytes, both from the compiler.
    static tarn_arena: u8;
    static tarn_arena_size: usize;
}

const PAGE: usize = 4096;
/// The stack is a quarter of the arena, but no more than this.
const LARGEST_STACK: usize = 8 << 20;

/// A run of free pages. Runs are kept in the order of their addresses, and
/// two that touch are made one. Everything in a free run but this header
/// is zero.
#[repr(C)]
struct Run {
    next: *mut Run,
    len: usize,
}

static FREE: Global<*mut Run> = Global::new(core::ptr::null_mut());
static STACK: Global<(usize, usize)> = Global::new((0, 0));

/// The size of the allocator's chunks, each for blocks of one size, and how
/// much it asks for at a time. Both are small: the arena is all there is,
/// and a chunk is taken whole by the first block of its size.
pub const CHUNK: usize = 64 << 10;
pub const REGION: usize = CHUNK;

/// Takes `len` bytes at `start` out of the run that `link` points to.
unsafe fn carve(link: *mut *mut Run, start: usize, len: usize) -> *mut u8 {
    unsafe {
        let run = *link;
        let before = start - run as usize;
        let after = run as usize + (*run).len - start - len;
        let mut rest = (*run).next;
        if after > 0 {
            let tail = (start + len) as *mut Run;
            (*tail).next = rest;
            (*tail).len = after;
            rest = tail;
        }
        if before > 0 {
            (*run).next = rest;
            (*run).len = before;
        } else {
            *link = rest;
            (*run).next = core::ptr::null_mut();
            (*run).len = 0;
        }
        start as *mut u8
    }
}

/// Fresh zeroed memory, or null: the lowest place in the arena where it
/// fits.
pub fn map(len: usize) -> *mut u8 {
    let len = len.next_multiple_of(PAGE);
    if len == 0 {
        return core::ptr::null_mut();
    }
    unsafe {
        let mut link = FREE.ptr();
        while !(*link).is_null() {
            let run = *link;
            if (*run).len >= len {
                return carve(link, run as usize, len);
            }
            link = &raw mut (*run).next;
        }
    }
    core::ptr::null_mut()
}

/// Fresh zeroed memory that starts at a multiple of `align`, or null: the
/// highest place in the arena where it fits. The allocator's chunks come
/// from here and are never given back; at the other end from the large
/// objects, which come and go, they do not cut the free memory into pieces
/// too small for the next large object.
pub fn map_aligned(len: usize, align: usize) -> *mut u8 {
    let len = len.next_multiple_of(PAGE);
    if len == 0 {
        return core::ptr::null_mut();
    }
    unsafe {
        let mut found: Option<(*mut *mut Run, usize)> = None;
        let mut link = FREE.ptr();
        while !(*link).is_null() {
            let run = *link;
            let end = run as usize + (*run).len;
            if (*run).len >= len {
                let start = (end - len) & !(align - 1);
                if start >= run as usize {
                    found = Some((link, start));
                }
            }
            link = &raw mut (*run).next;
        }
        match found {
            Some((link, start)) => carve(link, start, len),
            None => core::ptr::null_mut(),
        }
    }
}

pub fn unmap(p: *mut u8, len: usize) {
    let len = len.next_multiple_of(PAGE);
    if len == 0 {
        return;
    }
    unsafe {
        core::ptr::write_bytes(p, 0, len);
        let mut before: *mut Run = core::ptr::null_mut();
        let mut link = FREE.ptr();
        while !(*link).is_null() && (*link as usize) < p as usize {
            before = *link;
            link = &raw mut (*before).next;
        }
        let run = p as *mut Run;
        (*run).next = *link;
        (*run).len = len;
        *link = run;
        let after = (*run).next;
        if !after.is_null() && run as usize + len == after as usize {
            (*run).len += (*after).len;
            (*run).next = (*after).next;
            (*after).next = core::ptr::null_mut();
            (*after).len = 0;
        }
        if !before.is_null() && before as usize + (*before).len == run as usize {
            (*before).len += (*run).len;
            (*before).next = (*run).next;
            (*run).next = core::ptr::null_mut();
            (*run).len = 0;
        }
    }
}

/// Memory for the program's stack: where it starts and how long it is. The
/// stack the system gives a program is 16 KiB, which is not enough.
pub fn program_stack() -> (*mut u8, usize) {
    let (start, len) = STACK.get();
    (start as *mut u8, len)
}

/// Divides the arena into the stack, at its top, and free pages.
pub fn init() {
    START.set(ticks());
    unsafe {
        let arena = &raw const tarn_arena as usize;
        let start = arena.next_multiple_of(PAGE);
        let end = (arena + tarn_arena_size) & !(PAGE - 1);
        if end <= start {
            return;
        }
        let stack = ((end - start) / 4).min(LARGEST_STACK) & !(PAGE - 1);
        STACK.set((end - stack, stack));
        let run = start as *mut Run;
        (*run).next = core::ptr::null_mut();
        (*run).len = end - stack - start;
        FREE.set(run);
    }
}

// ---- Files ----

/// On Linux: files beneath an open directory, for the file systems that
/// `Fs.sub` makes. AetherOS has no symbolic links, so a path that stays in
/// a directory as it is written stays in it, and no directory is ever
/// opened for this (`fs::place`). Nothing reaches these.
pub mod within {
    const ENOSYS: isize = 38;

    pub unsafe fn open(_dir: i32, _path: *const u8, _flags: usize, _mode: usize) -> isize {
        -ENOSYS
    }

    pub unsafe fn kind(_dir: i32, _path: *const u8) -> i64 {
        0
    }

    pub unsafe fn names(_fd: i32, _each: &mut dyn FnMut(&[u8])) -> isize {
        -ENOSYS
    }

    pub unsafe fn make_dir(_dir: i32, _path: *mut u8, _mode: usize) -> isize {
        -ENOSYS
    }

    pub unsafe fn remove(_dir: i32, _path: *mut u8) -> isize {
        -ENOSYS
    }

    pub fn close(_fd: i32) {}
}

/// The mode of a path as Linux's `st_mode` has it, or the negated error
/// number as the system gives it.
fn stat(path: *const u8) -> isize {
    let mut st = c::Stat {
        mode: 0,
        nlink: 0,
        uid: 0,
        gid: 0,
        size: 0,
        mtime: 0,
    };
    let r = unsafe { c::stat(path, &mut st) };
    if r < 0 {
        return r as isize;
    }
    st.mode as isize
}

/// The mode of a path, or the negated error number. There are no links to
/// follow.
pub fn mode_of(path: *const u8, _follow: bool) -> isize {
    let mode = stat(path);
    if mode == -ENOENT { missing(path) } else { mode }
}

fn is_dir(path: *const u8) -> bool {
    let mode = stat(path);
    mode >= 0 && mode & S_IFMT == S_IFDIR
}

/// The system hands over at most this much of a directory, and there is no
/// asking for the rest.
const LISTING: usize = 64 << 10;
static NAMES: Global<[u8; LISTING]> = Global::new([0; LISTING]);

/// Calls `each` with every name in a directory, in the order the system
/// gives them. Returns 0, or the negated error number.
pub fn list(path: *const u8, each: &mut dyn FnMut(&[u8])) -> isize {
    // A listing of what is not there is empty, not an error: ask first.
    let mode = mode_of(path, true);
    if mode < 0 {
        return mode;
    }
    if mode & S_IFMT != S_IFDIR {
        return -ENOTDIR;
    }
    let buf = NAMES.ptr() as *mut u8;
    let n = unsafe { c::listdir(path, buf, LISTING as i64) };
    if n < 0 {
        return n as isize;
    }
    let names = unsafe { core::slice::from_raw_parts(buf, n as usize) };
    for name in names.split(|b| *b == b'\n') {
        if !name.is_empty() && name != b"." && name != b".." {
            each(name);
        }
    }
    0
}

/// 0 if the directory that would hold `path` is there, else the negated
/// error number that says what is in the way.
fn missing_parent(path: *const u8) -> isize {
    let bytes = unsafe { io::c_bytes(path) };
    let Some(slash) = bytes.iter().rposition(|b| *b == b'/') else {
        return 0;
    };
    if slash == 0 {
        return 0;
    }
    if slash > PATH_MAX {
        return -ENAMETOOLONG;
    }
    let mut parent = [0u8; PATH_MAX + 1];
    parent[..slash].copy_from_slice(&bytes[..slash]);
    let mode = mode_of(parent.as_ptr(), true);
    if mode < 0 {
        mode
    } else if mode & S_IFMT != S_IFDIR {
        -ENOTDIR
    } else {
        0
    }
}

pub fn mkdir(path: *const u8, mode: usize) -> isize {
    if unsafe { c::mkdir(path, mode as i32) } >= 0 {
        return 0;
    }
    if stat(path) >= 0 {
        return -EEXIST;
    }
    // Missing is all that is wrong with the path itself if its directory is
    // there; then the system had another reason.
    let why = missing_parent(path);
    if why == 0 { -EACCES } else { why }
}

pub fn unlink(path: *const u8) -> isize {
    if unsafe { c::unlink(path) } >= 0 {
        return 0;
    }
    let mode = mode_of(path, true);
    if mode < 0 {
        -ENOENT
    } else if mode & S_IFMT == S_IFDIR {
        -EISDIR
    } else {
        -EACCES
    }
}

pub fn rmdir(path: *const u8) -> isize {
    if unsafe { c::rmdir(path) } >= 0 {
        return 0;
    }
    let mode = mode_of(path, true);
    if mode < 0 {
        return -ENOENT;
    }
    if mode & S_IFMT != S_IFDIR {
        return -ENOTDIR;
    }
    let mut entries = 0;
    list(path, &mut |_| entries += 1);
    if entries > 0 { -ENOTEMPTY } else { -EACCES }
}

// ---- Time ----

/// The time-stamp counter when the program started, and how far it moves
/// in a millisecond (0 until measured).
static START: Global<u64> = Global::new(0);
static PER_MS: Global<u64> = Global::new(0);

fn ticks() -> u64 {
    let (lo, hi): (u32, u32);
    unsafe {
        asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack, preserves_flags));
    }
    (hi as u64) << 32 | lo as u64
}

/// Milliseconds since the program started: the system has no clock to ask.
pub fn now_ms() -> i64 {
    if PER_MS.get() == 0 {
        // A sleep ends on a tick of the system's timer. The first one lines
        // the measurement up with a tick; the second is then as long as it
        // says.
        const SPAN: u64 = 32;
        sleep_ms(1);
        let from = ticks();
        sleep_ms(SPAN as i64);
        PER_MS.set(((ticks() - from) / SPAN).max(1));
    }
    ((ticks() - START.get()) / PER_MS.get()) as i64
}

pub fn sleep_ms(ms: i64) {
    unsafe {
        c::sleep_ms(ms);
    }
}

// ---- Programs ----

/// Runs a program to its end and collects what it writes to its standard
/// output. `argv` is the name, the arguments and a null. A name without a
/// slash is looked for in `/bin`, as the system's shell does. Returns the
/// exit status, or the error number if the program could not be started.
pub unsafe fn run(
    name: &[u8],
    argv: *const *const u8,
    out_buf: &mut Buf,
    _err_buf: &mut Buf,
) -> Result<i64, isize> {
    unsafe {
        let mut count = 0;
        while !(*argv.add(count)).is_null() {
            if io::c_len(*argv.add(count)) > MAX_ARG_LEN {
                return Err(E2BIG);
            }
            count += 1;
        }
        if count > MAX_ARGS {
            return Err(E2BIG);
        }

        let mut path = [0u8; PATH_MAX + 1];
        let dir: &[u8] = if name.contains(&b'/') { b"" } else { b"/bin/" };
        if dir.len() + name.len() > PATH_MAX {
            return Err(ENAMETOOLONG);
        }
        path[..dir.len()].copy_from_slice(dir);
        path[dir.len()..dir.len() + name.len()].copy_from_slice(name);
        // The system reports a directory as missing; say what it is.
        if is_dir(path.as_ptr()) {
            return Err(EACCES);
        }

        let mut fds = [0i32; 2];
        if c::pipe(fds.as_mut_ptr()) < 0 {
            return Err(EMFILE);
        }
        let pid = c::spawn_io(path.as_ptr(), argv, -1, fds[1]);
        close(fds[1]);
        if pid < 0 {
            close(fds[0]);
            // -1 stands for a file that is not a program. An empty file,
            // one too large to load and one that is not there all come back
            // as missing.
            return Err(match pid as isize {
                -1 => ENOEXEC,
                e if e == -ENOENT && stat(path.as_ptr()) >= 0 => ENOEXEC,
                e if e == -ENOENT => -missing(path.as_ptr()),
                e => -e,
            });
        }
        let mut chunk = [0u8; 4096];
        loop {
            let n = read(fds[0], &mut chunk);
            if n <= 0 {
                break;
            }
            out_buf.push(&chunk[..n as usize]);
        }
        close(fds[0]);
        let mut status = 0i32;
        c::waitpid(pid, &mut status, 0);
        Ok(((status >> 8) & 0xff) as i64)
    }
}
