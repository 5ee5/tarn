//! The runtime library of native Tarn programs.
//!
//! Compiled code calls these functions for everything it does not do
//! inline: allocation and reference counting, strings and lists, the
//! universal operations (`==`, `<`, text, hashing), runtime errors and the
//! system. On Linux there is no C library underneath: the program starts at
//! `_start` here and talks to the kernel directly. Built with the feature
//! `aetheros` it is entered from that system's C library and calls it for
//! everything the system does (`os_aetheros.rs`).
//!
//! Conventions shared with the code generator (`src/native/` in the
//! compiler):
//!
//! - A Tarn value is one 64-bit word, or a few. `Int` is itself, `Float`
//!   its bit pattern, `Bool` 0 or 1, `()` 0. A small tuple or enum may be
//!   laid *flat*: it is its parts one after the other, or the index of its
//!   variant and then the fields of that variant, at most
//!   [`obj::MAX_WORDS`] words wherever the value is (`docs/VALUES.md`).
//!   Everything else is a pointer to an object that starts with a
//!   [`obj::Header`], except a variant without fields of an enum that is
//!   not flat, which is its index (always below [`obj::FIRST_POINTER`]).
//!   The type's descriptor says how many words a value is
//!   ([`obj::Desc::words`]); the fields of an object and the elements of a
//!   list lie one after the other, each as many words as its type says.
//! - Functions of this library take and return values of one word; a
//!   value of several is given by its address (`tarn_eq_at`).
//! - Functions borrow their arguments and return owned references.
//! - A position is a packed file, line and column; 0 stands for "the call
//!   that entered the standard library", which is kept in [`fail::ENTRY`].

#![no_std]
#![allow(clippy::missing_safety_doc)]

mod alloc;
// Shared with the interpreter, which uses all of it; the flags of `open`
// are written out in `fs.rs`, for both systems.
#[cfg(not(feature = "aetheros"))]
#[allow(dead_code)]
#[path = "../../src/beneath.rs"]
mod beneath;
mod fail;
mod fs;
mod global;
mod io;
mod list;
mod num;
mod obj;
#[cfg(not(feature = "aetheros"))]
mod os;
#[cfg(feature = "aetheros")]
#[path = "os_aetheros.rs"]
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
// the optimiser cannot turn them into calls to themselves. AetherOS's C
// library has some of them too; there these give way if both are linked.
#[cfg(not(feature = "aetheros"))]
macro_rules! export {
    ($name:literal) => {
        concat!("    .globl ", $name, "\n")
    };
}
#[cfg(feature = "aetheros")]
macro_rules! export {
    ($name:literal) => {
        concat!("    .weak ", $name, "\n")
    };
}

core::arch::global_asm!(concat!(
    r#"
"#,
    export!("memcpy"),
    r#"memcpy:
    mov rax, rdi
    cmp rdx, 64
    ja 3f
    // Short copies, which are most of them: eight bytes at a time, then
    // the rest one by one. `rep movsb` takes long to start.
    cmp rdx, 8
    jb 2f
1:
    mov rcx, [rsi]
    mov [rdi], rcx
    add rsi, 8
    add rdi, 8
    sub rdx, 8
    cmp rdx, 8
    jae 1b
2:
    test rdx, rdx
    jz 4f
    movzx ecx, byte ptr [rsi]
    mov [rdi], cl
    inc rsi
    inc rdi
    dec rdx
    jmp 2b
3:
    mov rcx, rdx
    rep movsb
4:
    ret

"#,
    export!("memmove"),
    r#"memmove:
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

"#,
    export!("memset"),
    r#"memset:
    mov r8, rdi
    mov eax, esi
    mov rcx, rdx
    rep stosb
    mov rax, r8
    ret

"#,
    export!("memcmp"),
    export!("bcmp"),
    r#"memcmp:
bcmp:
    xor eax, eax
    cmp rdx, 8
    jb 2f
1:
    // Eight bytes at a time while they are equal.
    mov rcx, [rdi]
    cmp rcx, [rsi]
    jne 3f
    add rdi, 8
    add rsi, 8
    sub rdx, 8
    cmp rdx, 8
    jae 1b
2:
    test rdx, rdx
    jz 4f
3:
    // The rest, or the eight bytes that hold the difference, one by one.
    movzx eax, byte ptr [rdi]
    movzx ecx, byte ptr [rsi]
    sub eax, ecx
    jne 4f
    inc rdi
    inc rsi
    dec rdx
    jnz 3b
4:
    ret

"#,
    export!("strlen"),
    r#"strlen:
    xor eax, eax
4:
    cmp byte ptr [rdi + rax], 0
    je 5f
    inc rax
    jmp 4b
5:
    ret
"#
));
