//! Linux, through its system calls. `os_aetheros.rs` is the same interface
//! for AetherOS.

use crate::alloc::Buf;
use crate::io;
use core::arch::asm;

#[inline]
unsafe fn syscall6(nr: usize, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize) -> isize {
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
            in("r8") e,
            in("r9") f,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

unsafe fn syscall3(nr: usize, a: usize, b: usize, c: usize) -> isize {
    unsafe { syscall6(nr, a, b, c, 0, 0, 0) }
}

pub const EINTR: isize = 4;
pub const AT_FDCWD: usize = -100isize as usize;

pub fn write(fd: i32, data: &[u8]) -> isize {
    unsafe { syscall3(1, fd as usize, data.as_ptr() as usize, data.len()) }
}

/// Writes everything, or returns the negated error number.
pub fn write_all(fd: i32, mut data: &[u8]) -> isize {
    while !data.is_empty() {
        let n = write(fd, data);
        if n == -EINTR {
            continue;
        }
        if n < 0 {
            return n;
        }
        data = &data[n as usize..];
    }
    0
}

pub fn read(fd: i32, buf: &mut [u8]) -> isize {
    loop {
        let n = unsafe { syscall3(0, fd as usize, buf.as_mut_ptr() as usize, buf.len()) };
        if n != -EINTR {
            return n;
        }
    }
}

/// `path` must end in a zero byte.
pub fn open(path: *const u8, flags: usize, mode: usize) -> isize {
    unsafe { syscall3(2, path as usize, flags, mode) }
}

pub fn close(fd: i32) {
    unsafe {
        syscall3(3, fd as usize, 0, 0);
    }
}

pub fn exit(code: i32) -> ! {
    loop {
        unsafe {
            syscall3(231, code as usize, 0, 0);
        }
    }
}

/// Fresh zeroed memory, or null.
pub fn map(len: usize) -> *mut u8 {
    // PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE
    let p = unsafe { syscall6(9, 0, len, 3, 0x22 | 0x4000, usize::MAX, 0) };
    if p < 0 && p > -4096 {
        core::ptr::null_mut()
    } else {
        p as *mut u8
    }
}

/// The size of the allocator's chunks, each for blocks of one size, and how
/// much it asks for at a time: memory that is not touched costs nothing
/// here.
pub const CHUNK: usize = 256 << 10;
pub const REGION: usize = 16 * CHUNK;

/// Fresh zeroed memory that starts at a multiple of `align`, or null. Both
/// numbers are multiples of the page size.
pub fn map_aligned(len: usize, align: usize) -> *mut u8 {
    // Map `align` more than needed, so that an aligned run fits, and give
    // back what lies before and after it.
    let raw = map(len + align);
    if raw.is_null() {
        return raw;
    }
    let start = (raw as usize).next_multiple_of(align);
    let before = start - raw as usize;
    if before > 0 {
        unmap(raw, before);
    }
    if align > before {
        unmap((start + len) as *mut u8, align - before);
    }
    start as *mut u8
}

pub fn unmap(p: *mut u8, len: usize) {
    unsafe {
        syscall3(11, p as usize, len, 0);
    }
}

/// The `st_mode` of a path, or the negated error number.
pub fn mode_of(path: *const u8, follow: bool) -> isize {
    let mut st = [0u64; 18];
    let flags = if follow { 0 } else { 0x100 };
    let r = unsafe {
        syscall6(
            262,
            AT_FDCWD,
            path as usize,
            st.as_mut_ptr() as usize,
            flags,
            0,
            0,
        )
    };
    if r < 0 {
        return r;
    }
    // st_mode is the 32-bit field at offset 24.
    (st[3] & 0xffff_ffff) as isize
}

fn getdents(fd: i32, buf: &mut [u8]) -> isize {
    unsafe { syscall3(217, fd as usize, buf.as_mut_ptr() as usize, buf.len()) }
}

/// Calls `each` with every name in a directory, in the order the system
/// gives them. Returns 0, or the negated error number.
pub fn list(path: *const u8, each: &mut dyn FnMut(&[u8])) -> isize {
    // O_RDONLY | O_DIRECTORY | O_CLOEXEC
    let fd = open(path, 0o200000 | 0o2000000, 0);
    if fd < 0 {
        return fd;
    }
    let mut buf = [0u8; 8192];
    let result = loop {
        let n = getdents(fd as i32, &mut buf);
        if n <= 0 {
            break n;
        }
        let mut at = 0usize;
        while at < n as usize {
            unsafe {
                // struct linux_dirent64: ino 8, off 8, reclen 2, type 1, name
                let entry = buf.as_ptr().add(at);
                let reclen = (entry.add(16) as *const u16).read_unaligned() as usize;
                let name = io::c_bytes(entry.add(19));
                if name != b"." && name != b".." {
                    each(name);
                }
                at += reclen;
            }
        }
    };
    close(fd as i32);
    result
}

pub fn mkdir(path: *const u8, mode: usize) -> isize {
    unsafe { syscall3(83, path as usize, mode, 0) }
}

pub fn unlink(path: *const u8) -> isize {
    unsafe { syscall3(87, path as usize, 0, 0) }
}

pub fn rmdir(path: *const u8) -> isize {
    unsafe { syscall3(84, path as usize, 0, 0) }
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    let mut ts = [0i64; 2];
    unsafe {
        syscall3(228, 0, ts.as_mut_ptr() as usize, 0);
    }
    ts[0] * 1000 + ts[1] / 1_000_000
}

pub fn sleep_ms(ms: i64) {
    let mut ts = [ms / 1000, (ms % 1000) * 1_000_000];
    // Sleeps the rest if a signal interrupts.
    while unsafe { syscall3(35, ts.as_ptr() as usize, ts.as_mut_ptr() as usize, 0) } == -EINTR {}
}

fn pipe(fds: &mut [i32; 2], cloexec: bool) -> isize {
    let flags = if cloexec { 0o2000000 } else { 0 };
    unsafe { syscall3(293, fds.as_mut_ptr() as usize, flags, 0) }
}

fn fork() -> isize {
    unsafe { syscall3(57, 0, 0, 0) }
}

fn dup2(from: i32, to: i32) -> isize {
    unsafe { syscall3(33, from as usize, to as usize, 0) }
}

fn execve(path: *const u8, argv: *const *const u8, envp: *const *const u8) -> isize {
    unsafe { syscall3(59, path as usize, argv as usize, envp as usize) }
}

/// Waits for a child and returns its raw status.
fn wait(pid: i32) -> i32 {
    let mut status = 0i32;
    loop {
        let r = unsafe {
            syscall6(
                61,
                pid as usize,
                &mut status as *mut i32 as usize,
                0,
                0,
                0,
                0,
            )
        };
        if r != -EINTR {
            return status;
        }
    }
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

fn poll(fds: &mut [PollFd]) -> isize {
    unsafe { syscall3(7, fds.as_mut_ptr() as usize, fds.len(), usize::MAX) }
}

/// In the child: tries to become `program`, looking through `PATH` if the
/// name has no slash. Returns the error number if it could not.
unsafe fn exec(program: &[u8], argv: *const *const u8) -> isize {
    let envp = io::ENVP.get();
    let mut path = [0u8; 4096];
    let mut attempt = |dir: &[u8]| -> isize {
        let need = dir.len() + 1 + program.len() + 1;
        if need > path.len() {
            return -36; // ENAMETOOLONG
        }
        let mut n = 0;
        if !dir.is_empty() {
            path[..dir.len()].copy_from_slice(dir);
            path[dir.len()] = b'/';
            n = dir.len() + 1;
        }
        path[n..n + program.len()].copy_from_slice(program);
        path[n + program.len()] = 0;
        execve(path.as_ptr(), argv, envp)
    };
    if program.contains(&b'/') {
        return -attempt(b"");
    }
    let search = io::env(b"PATH").unwrap_or(b"/usr/local/bin:/usr/bin:/bin");
    // Permission denied on one candidate must not hide that another works,
    // but it is the better message if none does.
    let mut error = 2;
    for dir in search.split(|b| *b == b':') {
        let dir = if dir.is_empty() { &b"."[..] } else { dir };
        let e = -attempt(dir);
        if e == 13 {
            error = 13;
        } else if e != 2 && e != 20 {
            return e;
        }
    }
    error
}

/// Runs a program to its end and collects what it writes to its standard
/// output and error. `argv` is the name, the arguments and a null. Returns
/// the exit status, or the error number if the program could not be
/// started.
pub unsafe fn run(
    name: &[u8],
    argv: *const *const u8,
    out_buf: &mut Buf,
    err_buf: &mut Buf,
) -> Result<i64, isize> {
    unsafe {
        let (mut out, mut err, mut status) = ([0i32; 2], [0i32; 2], [0i32; 2]);
        if pipe(&mut out, false) < 0 || pipe(&mut err, false) < 0 || pipe(&mut status, true) < 0 {
            return Err(24); // EMFILE
        }
        let pid = fork();
        if pid < 0 {
            return Err(-pid);
        }
        if pid == 0 {
            dup2(out[1], 1);
            dup2(err[1], 2);
            for fd in [out[0], out[1], err[0], err[1], status[0]] {
                close(fd);
            }
            // Only reached if the program could not be started: tell the
            // parent why through the pipe that a successful start closes.
            let errno = exec(name, argv) as i32;
            write(status[1], &errno.to_ne_bytes());
            exit(127);
        }
        for fd in [out[1], err[1], status[1]] {
            close(fd);
        }

        // Both streams are read as they come, so that the child never
        // waits on a full pipe.
        let mut fds = [
            PollFd {
                fd: out[0],
                events: 1,
                revents: 0,
            },
            PollFd {
                fd: err[0],
                events: 1,
                revents: 0,
            },
        ];
        let mut open = 2;
        let mut chunk = [0u8; 8192];
        while open > 0 {
            if poll(&mut fds) < 0 {
                continue;
            }
            for (i, fd) in fds.iter_mut().enumerate() {
                if fd.fd < 0 || fd.revents == 0 {
                    continue;
                }
                let n = read(fd.fd, &mut chunk);
                if n > 0 {
                    let buf = if i == 0 { &mut *out_buf } else { &mut *err_buf };
                    buf.push(&chunk[..n as usize]);
                } else {
                    close(fd.fd);
                    fd.fd = -1;
                    open -= 1;
                }
            }
        }
        let mut errno = [0u8; 4];
        let told = read(status[0], &mut errno);
        close(status[0]);
        let raw = wait(pid as i32);
        if told == 4 {
            return Err(i32::from_ne_bytes(errno) as isize);
        }
        // Ended by a signal: 128 + the signal, as shells report it.
        let signal = raw & 0x7f;
        Ok(if signal != 0 {
            (128 + signal) as i64
        } else {
            ((raw >> 8) & 0xff) as i64
        })
    }
}

/// The stack a program gets, and what is kept free below the limit for the
/// runtime's own functions, which do not check.
const STACK: usize = 1 << 30;
const SMALLEST_STACK: usize = 8 << 20;

/// Memory for the program's stack: where it starts and how long it is.
/// Recursion is limited by memory alone, so the stack is large. It is only
/// reserved; the system backs the pages that are touched.
pub fn program_stack() -> (*mut u8, usize) {
    let mut size = STACK;
    let mut stack = map(size);
    while stack.is_null() && size > SMALLEST_STACK {
        size /= 2;
        stack = map(size);
    }
    (stack, size)
}

/// Nothing to prepare on Linux.
pub fn init() {}
