//! Runtime errors (SPEC 12): flush standard output, report, exit with 101.

use crate::alloc::Buf;
use crate::global::Global;
use crate::io;
use crate::obj::Str;
use crate::os;
use crate::text;

/// The position of the innermost call from the program's own code into the
/// standard library. Code of the library reports its errors there.
#[unsafe(no_mangle)]
pub static tarn_entry: Global<u64> = Global::new(0);

/// The position of the call being made, or 0 if the caller is library
/// code: noted before every call of a function value, and before a call by
/// name of a function that checks the stack where it is entered (one with a
/// frame larger than a quarter of `start::MARGIN`; `enter_checked` in
/// `src/native/mod.rs`). A library function called through a function value
/// takes its entry position from here, and a function that finds the stack
/// used up where it is entered reports it here.
#[unsafe(no_mangle)]
pub static tarn_call_pos: Global<u64> = Global::new(0);

unsafe extern "C" {
    /// The paths of the program's source files, as strings; positions
    /// index into it.
    static tarn_files: [*const Str; 0];
}

// A position packs a file index, a line and a column.
const LINE_BITS: u32 = 24;
const COL_BITS: u32 = 20;

/// Writes `path:line:column` for a position.
pub fn position(pos: u64, out: &mut Buf) {
    let file = (pos >> (LINE_BITS + COL_BITS)) as usize;
    let line = (pos >> COL_BITS) & ((1 << LINE_BITS) - 1);
    let col = pos & ((1 << COL_BITS) - 1);
    unsafe {
        let files = &raw const tarn_files as *const *const Str;
        out.push((**files.add(file)).bytes());
    }
    out.push(b":");
    text::int(line as i64, out);
    out.push(b":");
    text::int(col as i64, out);
}

/// The position an error is reported at: the given one, or the entry into
/// the library if the code that failed belongs to the library.
pub fn resolve(pos: u64) -> u64 {
    if pos != 0 { pos } else { tarn_entry.get() }
}

/// Stops the program with a runtime error.
pub fn fail(pos: u64, message: &[u8]) -> ! {
    io::flush();
    let mut out = Buf::new(0);
    out.push(b"runtime error: ");
    out.push(message);
    out.push(b"\n");
    let pos = resolve(pos);
    if pos != 0 {
        out.push(b"  at ");
        position(pos, &mut out);
        out.push(b"\n");
    }
    os::write_all(2, out.bytes(0));
    os::exit(101)
}

/// Stops the program because the runtime itself is broken or misused.
pub fn fatal(message: &[u8]) -> ! {
    io::flush();
    os::write_all(2, b"tarn: ");
    os::write_all(2, message);
    os::write_all(2, b"\n");
    os::exit(102)
}

pub fn out_of_memory() -> ! {
    // No allocation here: there is no memory.
    io::flush();
    os::write_all(2, b"runtime error: out of memory\n");
    os::exit(101)
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_panic(pos: u64, message: &Str) -> ! {
    fail(pos, message.bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_err_overflow(pos: u64, op: u64) -> ! {
    let symbol: &[u8] = match op {
        0 => b"+",
        1 => b"-",
        2 => b"*",
        3 => b"/",
        _ => b"%",
    };
    let mut m = Buf::new(0);
    m.push(b"integer overflow in `");
    m.push(symbol);
    m.push(b"`");
    fail(pos, m.bytes(0))
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_err_div(pos: u64) -> ! {
    fail(pos, b"division by zero")
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_err_shift(pos: u64, count: i64) -> ! {
    let mut m = Buf::new(0);
    m.push(b"shift count ");
    text::int(count, &mut m);
    m.push(b" is out of range");
    fail(pos, m.bytes(0))
}

/// `what`: 0 for a list, 1 for a string.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_err_index(pos: u64, index: i64, len: i64, what: u64) -> ! {
    let mut m = Buf::new(0);
    m.push(b"index ");
    text::int(index, &mut m);
    m.push(b" is out of bounds for a ");
    m.push(if what == 0 { b"list" } else { b"string" });
    m.push(b" of length ");
    text::int(len, &mut m);
    fail(pos, m.bytes(0))
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_err_stack(pos: u64) -> ! {
    fail(pos, b"stack overflow")
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_err_match(pos: u64) -> ! {
    fail(pos, b"internal error: no arm of a `match` fits the value")
}

/// `path:line:column` of the call that entered the library, as a string.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_caller() -> *mut Str {
    let mut out = Buf::new(crate::strs::HEAD);
    let pos = tarn_entry.get();
    if pos != 0 {
        position(pos, &mut out);
    }
    crate::strs::finish(out)
}
