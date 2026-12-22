//! Running other programs.

use crate::alloc::{self, Buf};
use crate::global::Global;
use crate::io::{self, ERRNO};
use crate::obj::{List, Str, tarn_decref, tarn_incref};
use crate::os::{self, PollFd};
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
        os::execve(path.as_ptr(), argv, envp)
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

        let (mut out, mut err, mut status) = ([0i32; 2], [0i32; 2], [0i32; 2]);
        if os::pipe(&mut out, false) < 0
            || os::pipe(&mut err, false) < 0
            || os::pipe(&mut status, true) < 0
        {
            return failed(24); // EMFILE
        }
        let pid = os::fork();
        if pid < 0 {
            return failed(-pid);
        }
        if pid == 0 {
            os::dup2(out[1], 1);
            os::dup2(err[1], 2);
            for fd in [out[0], out[1], err[0], err[1], status[0]] {
                os::close(fd);
            }
            // Only reached if the program could not be started: tell the
            // parent why through the pipe that a successful start closes.
            let errno = exec(name, argv as *const *const u8) as i32;
            os::write(status[1], &errno.to_ne_bytes());
            os::exit(127);
        }
        for fd in [out[1], err[1], status[1]] {
            os::close(fd);
        }
        for i in 0..args.len + 1 {
            alloc::free(*argv.add(i) as *mut u8);
        }
        alloc::free(argv as *mut u8);

        // Both streams are read as they come, so that the child never
        // waits on a full pipe.
        let mut bufs = [Buf::new(strs::HEAD), Buf::new(strs::HEAD)];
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
            if os::poll(&mut fds) < 0 {
                continue;
            }
            for (fd, buf) in fds.iter_mut().zip(bufs.iter_mut()) {
                if fd.fd < 0 || fd.revents == 0 {
                    continue;
                }
                let n = os::read(fd.fd, &mut chunk);
                if n > 0 {
                    buf.push(&chunk[..n as usize]);
                } else {
                    os::close(fd.fd);
                    fd.fd = -1;
                    open -= 1;
                }
            }
        }
        let mut errno = [0u8; 4];
        let told = os::read(status[0], &mut errno);
        os::close(status[0]);
        let raw = os::wait(pid as i32);
        let [out_buf, err_buf] = bufs;
        if told == 4 {
            out_buf.discard();
            err_buf.discard();
            return failed(i32::from_ne_bytes(errno) as isize);
        }
        keep(&OUT, strs::finish(out_buf));
        keep(&ERR, strs::finish(err_buf));
        // Ended by a signal: 128 + the signal, as shells report it.
        let signal = raw & 0x7f;
        if signal != 0 {
            (128 + signal) as i64
        } else {
            ((raw >> 8) & 0xff) as i64
        }
    }
}
