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
    /// How many words a value of the type is, wherever it lies. One for a
    /// number or an address. More for a tuple or an enum that is laid flat
    /// (`docs/VALUES.md`): its parts, or the variant's index and then the
    /// fields of that variant, lie where the address would.
    pub words: usize,
    /// Not 0 if a value holds references that are counted.
    pub refs: u64,
    /// Which words are counted references: bit `i` for word `i` of the
    /// fields of a tuple, struct or closure object, or of a flat value
    /// itself. A word that is a reference in one variant and unused in the
    /// others has its bit, since an unused word is 0. [`SLOW`] if the bits
    /// cannot say it: a word is a number in one variant and a reference in
    /// another, or there are too many words. Then the descriptors of the
    /// fields are gone through.
    pub mask: u64,
}

pub const SLOW: u64 = u64::MAX;

/// The most words a value can be.
pub const MAX_WORDS: usize = 4;

#[repr(C)]
pub struct Variant {
    pub name: *const Str,
    pub n: u64,
    /// As [`Desc::mask`], for the fields of this variant.
    pub mask: u64,
    // Followed by `n` descriptor pointers.
}

#[repr(C)]
pub struct Hooks {
    pub eq: extern "C" fn(i64, i64) -> i64,
    pub text: extern "C" fn(i64) -> i64,
    pub hash: extern "C" fn(i64) -> i64,
}

impl Desc {
    /// True if values of this type are, or hold, references that are
    /// counted.
    pub fn counted(&self) -> bool {
        self.refs != 0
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

/// Calls `f` with every counted reference of the value at `at`: the word
/// itself, or the parts of a flat value that are references.
pub unsafe fn each_ref(desc: &Desc, at: *const u64, f: &mut dyn FnMut(u64)) {
    unsafe {
        if desc.refs == 0 {
            return;
        }
        if desc.words == 1 {
            f(*at);
            return;
        }
        if desc.mask != SLOW {
            let mut mask = desc.mask;
            while mask != 0 {
                f(*at.add(mask.trailing_zeros() as usize));
                mask &= mask - 1;
            }
            return;
        }
        if desc.kind == ENUM {
            // The index says which fields there are; most variants can
            // say with a mask of their own which of them are references.
            let variant = desc.variant(*at as usize);
            let mut part = at.add(1);
            if variant.mask != SLOW {
                let mut mask = variant.mask;
                while mask != 0 {
                    f(*part.add(mask.trailing_zeros() as usize));
                    mask &= mask - 1;
                }
                return;
            }
            for i in 0..variant.n as usize {
                let field = variant.field(i);
                each_ref(field, part, f);
                part = part.add(field.words);
            }
            return;
        }
        let mut part = at;
        for i in 0..desc.n as usize {
            let field = desc.field(i);
            each_ref(field, part, f);
            part = part.add(field.words);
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
/// Each element is as many words as its type says.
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
/// later use of one is caught. A use that counts stops the program; one
/// that only reads finds what `keep` left there, which shows in what the
/// program prints.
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

/// `n` more references to the object, if the word is one.
pub fn add_refs(v: u64, n: i64) {
    if v < FIRST_POINTER {
        return;
    }
    let p = v as *mut Header;
    unsafe {
        if CHECKING.get() && (*p).rc <= 0 {
            misuse(b"internal error: a freed object was used again");
        }
        (*p).rc += n;
    }
}

/// One more reference to every counted part of the flat value at `at`:
/// for the types whose compiled code would be a test for each variant.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_incref_at(desc: &Desc, at: *const u64) {
    unsafe { each_ref(desc, at, &mut |v| tarn_incref(v)) }
}

/// One reference fewer to every counted part of the flat value at `at`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_decref_at(desc: &Desc, at: *const u64) {
    unsafe { each_ref(desc, at, &mut |v| tarn_decref(v)) }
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

/// Takes one reference away from `v`. If it was the last, the object
/// joins the list of the dying, which is threaded through the count fields
/// and begins at `head`; the new beginning is returned. (By value: the
/// loop that frees keeps it in a register.)
#[inline(always)]
unsafe fn child(v: u64, head: *mut Header) -> *mut Header {
    unsafe {
        if v < FIRST_POINTER {
            return head;
        }
        let c = v as *mut Header;
        if CHECKING.get() && (*c).rc <= 0 {
            misuse(b"internal error: an object was freed twice");
        }
        (*c).rc -= 1;
        if (*c).rc == 0 {
            (*c).rc = head as i64;
            return c;
        }
        head
    }
}

/// The same for the words that `mask` has a bit for.
#[inline(always)]
unsafe fn masked(mut mask: u64, at: *const u64, mut head: *mut Header) -> *mut Header {
    unsafe {
        while mask != 0 {
            head = child(*at.add(mask.trailing_zeros() as usize), head);
            mask &= mask - 1;
        }
        head
    }
}

/// The same for a value of several words.
#[inline(never)]
unsafe fn flat_child(desc: &Desc, at: *const u64, head: *mut Header) -> *mut Header {
    let mut head = head;
    unsafe {
        each_ref(desc, at, &mut |v| head = child(v, head));
    }
    head
}

/// Lets go of `n` fields that lie one after the other from `at`: those
/// `mask` has a bit for, or, where it cannot say, by their descriptors,
/// which are every `step`-th word from `descs`.
#[inline(always)]
unsafe fn children(
    mask: u64,
    n: usize,
    descs: *const usize,
    step: usize,
    at: *const u64,
    head: *mut Header,
) -> *mut Header {
    unsafe {
        if mask != SLOW {
            return masked(mask, at, head);
        }
        by_descriptors(n, descs, step, at, head)
    }
}

/// The fields one by one, where the bits cannot say which are references.
/// Not part of the loop that frees: that loop is run for every object of a
/// program, and most have a mask.
#[inline(never)]
unsafe fn by_descriptors(
    n: usize,
    descs: *const usize,
    step: usize,
    mut at: *const u64,
    mut head: *mut Header,
) -> *mut Header {
    unsafe {
        for i in 0..n {
            let desc = &*(*descs.add(i * step) as *const Desc);
            if desc.words == 1 {
                if desc.refs != 0 {
                    head = child(*at, head);
                }
                at = at.add(1);
            } else {
                head = flat_child(desc, at, head);
                at = at.add(desc.words);
            }
        }
        head
    }
}

/// Frees an object whose count has reached zero, and everything that dies
/// with it. A chain of a million objects must not recurse a million deep:
/// the dying objects wait in a list threaded through their count fields.
unsafe fn release(first: *mut Header) {
    unsafe {
        let mut head = first;
        (*head).rc = 0;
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
                        let elem = desc.elem();
                        if elem.refs != 0 {
                            let items = list.items as *const u64;
                            if elem.words == 1 {
                                for i in 0..list.len {
                                    head = child(*items.add(i), head);
                                }
                            } else if elem.mask != SLOW {
                                for i in 0..list.len {
                                    head = masked(elem.mask, items.add(i * elem.words), head);
                                }
                            } else {
                                for i in 0..list.len {
                                    head = flat_child(elem, items.add(i * elem.words), head);
                                }
                            }
                        }
                        if !list.items.is_null() {
                            alloc::free(list.items as *mut u8);
                        }
                    }
                    TUPLE => {
                        head = children(desc.mask, desc.n as usize, desc.extra, 1, slots, head);
                    }
                    // Pairs of name and descriptor.
                    STRUCT => {
                        let descs = desc.extra.add(1);
                        head = children(desc.mask, desc.n as usize, descs, 2, slots, head);
                    }
                    // A closure keeps its code pointer in the first slot.
                    CLOSURE => {
                        let at = slots.add(1);
                        head = children(desc.mask, desc.n as usize, desc.extra, 1, at, head);
                    }
                    ENUM => {
                        let variant = desc.variant(*slots as usize);
                        let descs = (variant as *const Variant).add(1) as *const usize;
                        let (mask, n) = (variant.mask, variant.n as usize);
                        head = children(mask, n, descs, 1, slots.add(1), head);
                    }
                    _ => {}
                }
            }
            LIVE.set(LIVE.get() - 1);
            if CHECKING.get() {
                keep(o);
            } else {
                alloc::free(o as *mut u8);
            }
        }
    }
}

/// What becomes of a freed object when checking is on: it stays, marked,
/// and reads as a string of `~`, as an empty list, or as fields that are
/// all `~~~~~~~~` (no number a program is likely to print, no variant, and
/// an address that nothing is at). Out of line: this is not what `release`
/// is there for, and `release` is where a program that allocates spends
/// its time.
#[cold]
#[inline(never)]
unsafe fn keep(o: *mut Header) {
    unsafe {
        let desc = (*o).desc;
        if desc.is_null() {
            let s = o as *mut Str;
            core::ptr::write_bytes(s.add(1) as *mut u8, b'~', (*s).len);
        } else if (*desc).kind == LIST {
            let list = o as *mut List;
            (*list).len = 0;
            (*list).cap = 0;
            (*list).items = core::ptr::null_mut();
        } else {
            let size = alloc::capacity(o as *mut u8);
            core::ptr::write_bytes((o as *mut u8).add(FIELDS), b'~', size - FIELDS);
        }
        (*o).rc = FREED;
    }
}
