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
