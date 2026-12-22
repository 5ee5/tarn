//! The runtime library of native Tarn programs.
//!
//! Compiled code calls these functions for everything it does not do
//! inline: allocation and reference counting, strings and lists, the
//! universal operations (`==`, `<`, text, hashing), runtime errors and the
//! system. There is no C library underneath: the program starts at `_start`
//! here and talks to the kernel directly.
//!
//! Conventions shared with the code generator (`src/native/` in the
//! compiler):
//!
//! - Every Tarn value is one 64-bit word. `Int` is itself, `Float` its bit
//!   pattern, `Bool` 0 or 1, `()` 0. Everything else is a pointer to an
//!   object that starts with a [`obj::Header`], except a variant without
//!   fields, which is its index (always below [`obj::FIRST_POINTER`]).
//! - Functions borrow their arguments and return owned references.
//! - A position is a packed file, line and column; 0 stands for "the call
//!   that entered the standard library", which is kept in [`fail::ENTRY`].

#![no_std]
#![allow(clippy::missing_safety_doc)]

mod alloc;
mod fail;
mod fs;
mod global;
mod io;
mod list;
mod num;
mod obj;
mod os;
mod proc;
mod start;
mod strs;
#[path = "../../src/text.rs"]
mod text;
mod universal;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    fail::fatal(b"internal error: the runtime panicked")
}

// The precompiled `core` refers to these even though nothing unwinds.
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}

#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_Resume() -> ! {
    os::exit(134)
}

// The compiler expects these to exist. They are written in assembly so that
// the optimiser cannot turn them into calls to themselves.
core::arch::global_asm!(
    r#"
    .globl memcpy
memcpy:
    mov rax, rdi
    mov rcx, rdx
    rep movsb
    ret

    .globl memmove
memmove:
    mov rax, rdi
    mov rcx, rdx
    cmp rdi, rsi
    jbe 2f
    lea rdi, [rdi + rcx - 1]
    lea rsi, [rsi + rcx - 1]
    std
    rep movsb
    cld
    ret
2:
    rep movsb
    ret

    .globl memset
memset:
    mov r8, rdi
    mov eax, esi
    mov rcx, rdx
    rep stosb
    mov rax, r8
    ret

    .globl memcmp
    .globl bcmp
memcmp:
bcmp:
    xor eax, eax
    test rdx, rdx
    jz 3f
    mov rcx, rdx
    repe cmpsb
    je 3f
    movzx eax, byte ptr [rdi - 1]
    movzx ecx, byte ptr [rsi - 1]
    sub eax, ecx
3:
    ret

    .globl strlen
strlen:
    xor eax, eax
4:
    cmp byte ptr [rdi + rax], 0
    je 5f
    inc rax
    jmp 4b
5:
    ret
"#
);
