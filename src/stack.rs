//! A deep stack for the recursive parts of the compiler.
//!
//! The parser, the formatter and the later passes walk the syntax tree
//! recursively. The parser limits nesting to a fixed depth, so the recursion
//! is bounded, but a bounded recursion still needs room: in a debug build 100
//! levels of nested expressions use several megabytes, more than the 2 MiB a
//! Rust thread gets by default. Rather than let the caller's thread decide
//! whether a legal program overflows the stack, every recursive entry point
//! runs on a thread with a stack of known size.

use std::cell::Cell;

/// Stack size of the worker thread. The memory is reserved, not committed:
/// only the pages actually touched are ever backed by RAM.
pub const STACK_BYTES: usize = 64 << 20;

thread_local! {
    static ON_DEEP_STACK: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` on a thread with a deep stack and returns its result. Calls made
/// from inside `f` run directly, so wrapping a whole command or a whole test
/// loop in one call costs one thread, not one per entry point.
pub fn with_deep_stack<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if ON_DEEP_STACK.get() {
        return f();
    }
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, || {
                ON_DEEP_STACK.set(true);
                f()
            });
        match worker {
            Ok(handle) => match handle.join() {
                Ok(result) => result,
                Err(panic) => std::panic::resume_unwind(panic),
            },
            // The closure was moved into the failed spawn, so there is nothing
            // left to run here. Running out of threads or address space at
            // this point is not something the compiler can work around.
            Err(e) => panic!("cannot start a compiler thread: {e}"),
        }
    })
}

/// Stack size for running a program: its recursion is limited by the stack
/// alone, so it gets a lot. Also reserved, not committed.
pub const RUN_STACK_BYTES: usize = 1 << 30;

thread_local! {
    /// The lowest address of this thread's stack, if `with_stack` made it.
    static STACK_END: Cell<usize> = const { Cell::new(0) };
}

/// Runs `f` on a new thread whose stack has `bytes` bytes, or as many as
/// the system gives (halving down to [`STACK_BYTES`]).
pub fn with_stack<R: Send>(bytes: usize, f: impl FnOnce() -> R + Send) -> R {
    // The job stays in the slot until a thread has really started.
    let slot = std::sync::Mutex::new(Some(f));
    let mut size = bytes.max(STACK_BYTES);
    loop {
        let result = std::thread::scope(|scope| {
            let worker = std::thread::Builder::new()
                .stack_size(size)
                .spawn_scoped(scope, || {
                    let job = slot.lock().ok().and_then(|mut s| s.take());
                    job.map(|job| {
                        ON_DEEP_STACK.set(true);
                        let here = 0u8;
                        // A little is in use already; keep clear of the very end.
                        STACK_END
                            .set((&here as *const u8 as usize).saturating_sub(size - (64 << 10)));
                        job()
                    })
                });
            match worker {
                Ok(handle) => match handle.join() {
                    Ok(result) => result,
                    Err(panic) => std::panic::resume_unwind(panic),
                },
                Err(_) => None,
            }
        });
        match result {
            Some(r) => return r,
            None if size > STACK_BYTES => size /= 2,
            None => panic!("cannot start a thread with a {size}-byte stack"),
        }
    }
}

/// The lowest stack address that code on this thread may use if it leaves
/// `margin` bytes free. On a thread that `with_stack` did not make, the
/// size is unknown and one megabyte below the caller is assumed.
pub fn floor(margin: usize) -> usize {
    let end = STACK_END.get();
    if end != 0 {
        return end + margin;
    }
    let here = 0u8;
    (&here as *const u8 as usize).saturating_sub(1 << 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_calls_share_the_thread() {
        let outer = with_deep_stack(|| {
            let id = std::thread::current().id();
            (id, with_deep_stack(|| std::thread::current().id()))
        });
        assert_eq!(outer.0, outer.1);
        assert_ne!(outer.0, std::thread::current().id());
    }

    #[test]
    fn deep_recursion_fits() {
        fn depth(n: u32) -> u32 {
            // A kilobyte of stack per call that the optimiser cannot remove.
            let pad = std::hint::black_box([n as u8; 1024]);
            if n == 0 {
                u32::from(pad[0])
            } else {
                1 + depth(n - 1)
            }
        }
        // About 16 MiB of frames: far past the default 2 MiB of a test thread.
        assert_eq!(with_deep_stack(|| depth(12_000)), 12_000);
    }
}
