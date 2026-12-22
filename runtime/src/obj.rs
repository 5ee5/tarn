//! Objects, their descriptors and reference counting.

use crate::alloc;
use crate::fail;
use crate::global::Global;

/// Every heap object starts with this.
#[repr(C)]
pub struct Header {
    /// The number of references. Objects in the program's data (string
    /// literals, functions used as values) start at 2^62 and are counted
    /// like any other, without ever reaching zero.
    pub rc: i64,
    /// What the object holds, for freeing it. Null for strings, which hold
    /// no references.
    pub desc: *const Desc,
}

/// The count of an object that has been freed, when checking is on.
const FREED: i64 = -0x0DEAD;

/// Values below this are variants without fields, not pointers.
pub const FIRST_POINTER: u64 = 4096;

pub const INT: u64 = 0;
pub const FLOAT: u64 = 1;
pub const BOOL: u64 = 2;
pub const UNIT: u64 = 3;
pub const STR: u64 = 4;
pub const LIST: u64 = 5;
pub const TUPLE: u64 = 6;
pub const STRUCT: u64 = 7;
pub const ENUM: u64 = 8;
pub const FN: u64 = 9;
pub const NEVER: u64 = 10;
/// Not a type: the layout of one lambda's captured values.
pub const CLOSURE: u64 = 11;

/// A type, as the compiler describes it in the program's data.
#[repr(C)]
pub struct Desc {
    pub kind: u64,
    /// Fields of a tuple or struct, variants of an enum, captures of a
    /// closure.
    pub n: u64,
    /// The name of a struct or enum.
    pub name: *const Str,
    /// LIST: the element's descriptor. TUPLE, CLOSURE: `n` descriptors.
    /// STRUCT: `n` pairs of field name and descriptor. ENUM: `n` pointers
    /// to [`Variant`].
    pub extra: *const usize,
    /// For `Map`: its equality, text and hash functions, written in Tarn.
    pub hooks: *const Hooks,
}

#[repr(C)]
pub struct Variant {
    pub name: *const Str,
    pub n: u64,
    // Followed by `n` descriptor pointers.
}

#[repr(C)]
pub struct Hooks {
    pub eq: extern "C" fn(i64, i64) -> i64,
    pub text: extern "C" fn(i64) -> i64,
    pub hash: extern "C" fn(i64) -> i64,
}

impl Desc {
    /// True if values of this type are references that are counted.
    pub fn counted(&self) -> bool {
        !matches!(self.kind, INT | FLOAT | BOOL | UNIT | NEVER)
    }

    pub unsafe fn elem(&self) -> &Desc {
        unsafe { &*(self.extra as *const Desc) }
    }

    pub unsafe fn field(&self, i: usize) -> &Desc {
        unsafe {
            let step = if self.kind == STRUCT { 2 } else { 1 };
            let offset = if self.kind == STRUCT { 1 } else { 0 };
            &*(*self.extra.add(i * step + offset) as *const Desc)
        }
    }

    pub unsafe fn field_name(&self, i: usize) -> &Str {
        unsafe { &*(*self.extra.add(i * 2) as *const Str) }
    }

    pub unsafe fn variant(&self, i: usize) -> &Variant {
        unsafe { &*(*self.extra.add(i) as *const Variant) }
    }
}

impl Variant {
    pub unsafe fn field(&self, i: usize) -> &Desc {
        unsafe {
            let fields = (self as *const Variant).add(1) as *const *const Desc;
            &**fields.add(i)
        }
    }
}

/// A string: the header, the length, then the bytes.
#[repr(C)]
pub struct Str {
    pub head: Header,
    pub len: usize,
}

impl Str {
    pub fn bytes(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts((self as *const Str).add(1) as *const u8, self.len) }
    }
}

/// A list: the elements are in a separate block, so that the list can grow.
#[repr(C)]
pub struct List {
    pub head: Header,
    pub len: usize,
    pub cap: usize,
    pub items: *mut i64,
}

/// Offsets the code generator uses too.
pub const FIELDS: usize = 16;
pub const ENUM_FIELDS: usize = 24;

pub static LIVE: Global<i64> = Global::new(0);
/// Set by `TARN_LEAKS=1`: freed objects are kept and marked, so that any
/// later use of one is caught.
pub static CHECKING: Global<bool> = Global::new(false);

/// A new object of `size` bytes with one reference.
pub fn new(desc: *const Desc, size: usize) -> *mut Header {
    let p = alloc::alloc(size) as *mut Header;
    unsafe {
        (*p).rc = 1;
        (*p).desc = desc;
    }
    LIVE.set(LIVE.get() + 1);
    p
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_alloc(desc: *const Desc, size: usize) -> *mut Header {
    new(desc, size)
}

#[cold]
fn misuse(what: &[u8]) -> ! {
    fail::fatal(what)
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_incref(v: u64) {
    if v < FIRST_POINTER {
        return;
    }
    let p = v as *mut Header;
    unsafe {
        if CHECKING.get() && (*p).rc <= 0 {
            misuse(b"internal error: a freed object was used again");
        }
        (*p).rc += 1;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_decref(v: u64) {
    if v < FIRST_POINTER {
        return;
    }
    let p = v as *mut Header;
    unsafe {
        if CHECKING.get() && (*p).rc <= 0 {
            misuse(b"internal error: an object was freed twice");
        }
        (*p).rc -= 1;
        if (*p).rc == 0 {
            release(p);
        }
    }
}

/// Frees an object whose count has reached zero, and everything that dies
/// with it. A chain of a million objects must not recurse a million deep:
/// the dying objects wait in a list threaded through their count fields.
unsafe fn release(first: *mut Header) {
    unsafe {
        let mut head = first;
        (*head).rc = 0;
        // Queues `v` if this was its last reference.
        let child = |v: u64, head: &mut *mut Header| {
            if v < FIRST_POINTER {
                return;
            }
            let c = v as *mut Header;
            if CHECKING.get() && (*c).rc <= 0 {
                misuse(b"internal error: an object was freed twice");
            }
            (*c).rc -= 1;
            if (*c).rc == 0 {
                (*c).rc = *head as i64;
                *head = c;
            }
        };
        while !head.is_null() {
            let o = head;
            head = (*o).rc as *mut Header;
            let desc = (*o).desc;
            if !desc.is_null() {
                let desc = &*desc;
                let slots = (o as *mut u8).add(FIELDS) as *const u64;
                match desc.kind {
                    LIST => {
                        let list = &*(o as *const List);
                        if desc.elem().counted() {
                            for i in 0..list.len {
                                child(*list.items.add(i) as u64, &mut head);
                            }
                        }
                        if !list.items.is_null() {
                            alloc::free(list.items as *mut u8);
                        }
                    }
                    TUPLE | STRUCT | CLOSURE => {
                        // A closure keeps its code pointer in the first slot.
                        let skip = if desc.kind == CLOSURE { 1 } else { 0 };
                        for i in 0..desc.n as usize {
                            if desc.field(i).counted() {
                                child(*slots.add(i + skip), &mut head);
                            }
                        }
                    }
                    ENUM => {
                        let variant = desc.variant(*slots as usize);
                        for i in 0..variant.n as usize {
                            if variant.field(i).counted() {
                                child(*slots.add(i + 1), &mut head);
                            }
                        }
                    }
                    _ => {}
                }
            }
            LIVE.set(LIVE.get() - 1);
            if CHECKING.get() {
                (*o).rc = FREED;
            } else {
                alloc::free(o as *mut u8);
            }
        }
    }
}
