//! The Linux system calls the runtime uses.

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

pub fn getdents(fd: i32, buf: &mut [u8]) -> isize {
    unsafe { syscall3(217, fd as usize, buf.as_mut_ptr() as usize, buf.len()) }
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

pub fn pipe(fds: &mut [i32; 2], cloexec: bool) -> isize {
    let flags = if cloexec { 0o2000000 } else { 0 };
    unsafe { syscall3(293, fds.as_mut_ptr() as usize, flags, 0) }
}

pub fn fork() -> isize {
    unsafe { syscall3(57, 0, 0, 0) }
}

pub fn dup2(from: i32, to: i32) -> isize {
    unsafe { syscall3(33, from as usize, to as usize, 0) }
}

pub fn execve(path: *const u8, argv: *const *const u8, envp: *const *const u8) -> isize {
    unsafe { syscall3(59, path as usize, argv as usize, envp as usize) }
}

/// Waits for a child and returns its raw status.
pub fn wait(pid: i32) -> i32 {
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
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

pub fn poll(fds: &mut [PollFd]) -> isize {
    unsafe { syscall3(7, fds.as_mut_ptr() as usize, fds.len(), usize::MAX) }
}
