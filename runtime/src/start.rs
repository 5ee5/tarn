//! Where a program begins and ends.

use crate::alloc::Buf;
use crate::fail;
use crate::global::Global;
use crate::io;
use crate::obj;
use crate::os;
use crate::proc;
use crate::text;

/// The lowest address that the stack pointer of a function that makes a
/// call may have. Compiled code compares the stack pointer with it before
/// every call, and where a function with a large frame is entered.
#[unsafe(no_mangle)]
pub static tarn_stack_limit: Global<usize> = Global::new(0);

/// Arguments consumed by the runtime itself (the number of a test).
pub static SKIPPED_ARGS: Global<usize> = Global::new(0);

/// What is kept free below the stack limit, for what does not check: the
/// frame of a function that is called, the frame of the function it calls
/// if it is the one inside a function value, and the runtime's own
/// functions. The compiler lets a frame be a quarter of this
/// (`LARGEST_FRAME` in `src/native/mod.rs`) and has larger ones checked
/// where the function is entered, which leaves half for the runtime. That
/// needs about 9 KiB (`tarn_fs_read` and `tarn_proc_run` have buffers of
/// 8 KiB in their frames; nothing else comes near) plus, on AetherOS, the
/// little its C library takes; the functions that call themselves
/// (`universal.rs`) compare with the limit at every step.
const MARGIN: usize = 256 << 10;

/// The tests of a program compiled for `tarn test`: a count, then that
/// many functions. A normal program has a count of 0.
#[repr(C)]
pub struct Tests {
    count: usize,
    first: [extern "C" fn(); 0],
}

unsafe extern "C" {
    /// The compiled program: runs `main` and returns the exit status.
    fn tarn_main() -> i64;
    static tarn_tests: Tests;
    /// Runs `f` on the stack that ends at `top`.
    fn tarn_on_stack(f: extern "C" fn() -> i64, top: *mut u8) -> i64;
}

// On Linux the program starts here. On AetherOS it starts in the system's
// own `crt0`, which calls `main` below.
#[cfg(not(feature = "aetheros"))]
core::arch::global_asm!(
    r#"
    .globl _start
_start:
    xor ebp, ebp
    mov rdi, rsp
    and rsp, -16
    call tarn_rt_start
    ud2
"#
);

core::arch::global_asm!(
    r#"
    .globl tarn_on_stack
tarn_on_stack:
    push rbp
    mov rbp, rsp
    mov rsp, rsi
    call rdi
    mov rsp, rbp
    pop rbp
    ret
"#
);

extern "C" fn run() -> i64 {
    unsafe {
        let tests = &raw const tarn_tests;
        if (*tests).count == 0 {
            return tarn_main();
        }
        // A test program runs the one test whose number is its first
        // argument, and prints the count without one.
        SKIPPED_ARGS.set(1);
        let argv = io::ARGV.get();
        if io::ARGC.get() < 2 {
            let mut out = Buf::new(0);
            text::int((*tests).count as i64, &mut out);
            out.push(b"\n");
            os::write_all(1, out.bytes(0));
            return 0;
        }
        let mut index = 0usize;
        for &digit in io::c_bytes(*argv.add(1)) {
            if !digit.is_ascii_digit() {
                fail::fatal(b"a test program takes the number of a test");
            }
            index = index
                .saturating_mul(10)
                .saturating_add((digit - b'0') as usize);
        }
        if index >= (*tests).count {
            fail::fatal(b"there is no test with that number");
        }
        let first = (&raw const (*tests).first) as *const extern "C" fn();
        (*first.add(index))();
        0
    }
}

#[cfg(not(feature = "aetheros"))]
#[unsafe(no_mangle)]
unsafe extern "C" fn tarn_rt_start(sp: *const usize) -> ! {
    unsafe {
        // The kernel leaves argc, argv, a null, envp, a null on the stack.
        let argc = *sp;
        let argv = sp.add(1) as *const *const u8;
        io::ARGC.set(argc);
        io::ARGV.set(argv);
        io::ENVP.set(argv.add(argc + 1));
    }
    start()
}

/// Called by tinylibc's `crt0`. AetherOS passes arguments and nothing else:
/// there is no environment.
#[cfg(feature = "aetheros")]
#[unsafe(no_mangle)]
unsafe extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    io::ARGC.set(argc.max(0) as usize);
    io::ARGV.set(argv);
    start()
}

fn start() -> ! {
    os::init();
    let leaks = io::env(b"TARN_LEAKS").is_some_and(|v| !v.is_empty() && v != b"0");
    obj::CHECKING.set(leaks);

    let (stack, size) = os::program_stack();
    if stack.is_null() {
        fail::out_of_memory();
    }
    tarn_stack_limit.set(stack as usize + MARGIN);
    let status = unsafe { tarn_on_stack(run, stack.add(size)) };

    io::flush();
    if leaks {
        proc::forget();
        let mut out = Buf::new(0);
        out.push(b"TARN_LEAKS: ");
        text::int(obj::LIVE.get(), &mut out);
        out.push(b" objects alive at exit\n");
        os::write_all(2, out.bytes(0));
    }
    os::exit((status & 0xff) as i32)
}
