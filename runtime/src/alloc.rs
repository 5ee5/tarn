//! The allocator: size classes carved out of aligned chunks.
//!
//! Memory comes from the system in regions that are cut into chunks of
//! [`CHUNK`] bytes, aligned to their size. A chunk holds blocks of one size
//! and starts with that size, so freeing needs only the pointer: mask it to
//! find the chunk, read the size, push the block on that size's free list.
//! Requests too large for a chunk get a mapping of their own, laid out the
//! same way, which is given back to the system when freed.

use crate::fail;
use crate::global::Global;
use crate::os;

const CHUNK: usize = 256 << 10;
/// Space kept at the start of each chunk for its header; also the alignment
/// of every block.
const HEAD: usize = 16;
/// Chunks fetched from the system at a time.
const REGION: usize = 16 * CHUNK;
/// Sizes up to this are multiples of 16; above it they grow by half steps.
const SMALL: usize = 1024;
const LARGEST: usize = 32768;
const CLASSES: usize = SMALL / 16 + 10;

#[repr(C)]
struct ChunkHead {
    /// Size of the blocks in this chunk; for a mapping of its own, the
    /// length of the whole mapping, with the top bit set.
    size: usize,
    _pad: usize,
}

const OWN_MAPPING: usize = 1 << 63;

struct Class {
    /// Freed blocks, linked through their first word.
    free: *mut u8,
    /// The unused part of the newest chunk of this class.
    next: *mut u8,
    end: *mut u8,
}

struct State {
    classes: [Class; CLASSES],
    /// The unused part of the newest region.
    region: *mut u8,
    region_end: *mut u8,
}

static STATE: Global<State> = Global::new(State {
    classes: [const {
        Class {
            free: core::ptr::null_mut(),
            next: core::ptr::null_mut(),
            end: core::ptr::null_mut(),
        }
    }; CLASSES],
    region: core::ptr::null_mut(),
    region_end: core::ptr::null_mut(),
});

/// The class and block size for a request.
fn class_of(size: usize) -> (usize, usize) {
    if size <= SMALL {
        let index = size.max(1).div_ceil(16);
        return (index - 1, index * 16);
    }
    // 1536, 2048, 3072, 4096, ... 32768
    let mut index = SMALL / 16;
    let mut block = SMALL * 3 / 2;
    loop {
        if size <= block {
            return (index, block);
        }
        // Alternate between 1.5 * 2^k and 2^(k+1).
        block = if block.is_power_of_two() {
            block * 3 / 2
        } else {
            block / 3 * 4
        };
        index += 1;
    }
}

/// A fresh chunk, aligned to [`CHUNK`].
unsafe fn new_chunk(state: &mut State) -> *mut u8 {
    unsafe {
        if state.region.is_null() || state.region == state.region_end {
            // Map one chunk more than needed, so that an aligned run fits.
            let raw = os::map(REGION + CHUNK);
            if raw.is_null() {
                fail::out_of_memory();
            }
            let start = (raw as usize).next_multiple_of(CHUNK) as *mut u8;
            state.region = start;
            state.region_end = start.add(REGION);
        }
        let chunk = state.region;
        state.region = chunk.add(CHUNK);
        chunk
    }
}

/// Memory for `size` bytes, aligned to 16. Never null.
pub fn alloc(size: usize) -> *mut u8 {
    unsafe {
        let state = &mut *STATE.ptr();
        if size > LARGEST {
            let len = (size + HEAD).next_multiple_of(4096) + CHUNK;
            let raw = os::map(len);
            if raw.is_null() {
                fail::out_of_memory();
            }
            // Give back what lies before the aligned start; remember the
            // rest, so that all of it can be unmapped later.
            let start = (raw as usize).next_multiple_of(CHUNK) as *mut u8;
            let skipped = start as usize - raw as usize;
            if skipped > 0 {
                os::unmap(raw, skipped);
            }
            let head = start as *mut ChunkHead;
            (*head).size = (len - skipped) | OWN_MAPPING;
            return start.add(HEAD);
        }
        let (index, block) = class_of(size);
        let class = &mut state.classes[index];
        if !class.free.is_null() {
            let p = class.free;
            class.free = *(p as *mut *mut u8);
            return p;
        }
        if class.next.is_null() || (class.end as usize) - (class.next as usize) < block {
            let chunk = new_chunk(state);
            (*(chunk as *mut ChunkHead)).size = block;
            let class = &mut state.classes[index];
            class.next = chunk.add(HEAD);
            class.end = chunk.add(CHUNK);
        }
        let class = &mut state.classes[index];
        let p = class.next;
        class.next = p.add(block);
        p
    }
}

pub fn free(p: *mut u8) {
    unsafe {
        let head = ((p as usize) & !(CHUNK - 1)) as *mut ChunkHead;
        let size = (*head).size;
        if size & OWN_MAPPING != 0 {
            os::unmap(head as *mut u8, size & !OWN_MAPPING);
            return;
        }
        let state = &mut *STATE.ptr();
        let (index, _) = class_of(size);
        let class = &mut state.classes[index];
        *(p as *mut *mut u8) = class.free;
        class.free = p;
    }
}

/// How many bytes the block at `p` can hold.
pub fn capacity(p: *mut u8) -> usize {
    unsafe {
        let head = ((p as usize) & !(CHUNK - 1)) as *mut ChunkHead;
        let size = (*head).size;
        if size & OWN_MAPPING != 0 {
            (size & !OWN_MAPPING) - HEAD
        } else {
            size
        }
    }
}

/// A byte buffer that grows, for building strings.
pub struct Buf {
    pub ptr: *mut u8,
    pub len: usize,
    cap: usize,
}

impl Buf {
    /// `reserve` bytes are left free at the start, for an object header.
    pub fn new(reserve: usize) -> Buf {
        let cap = 64usize.max(reserve * 2);
        let ptr = alloc(cap);
        Buf {
            ptr,
            len: reserve,
            cap: capacity(ptr).max(cap),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.len + bytes.len() > self.cap {
            let cap = (self.cap * 2).max(self.len + bytes.len());
            let ptr = alloc(cap);
            unsafe {
                core::ptr::copy_nonoverlapping(self.ptr, ptr, self.len);
            }
            free(self.ptr);
            self.ptr = ptr;
            self.cap = capacity(ptr).max(cap);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.add(self.len), bytes.len());
        }
        self.len += bytes.len();
    }

    pub fn bytes(&self, from: usize) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.ptr.add(from), self.len - from) }
    }

    pub fn discard(self) {
        free(self.ptr);
    }
}

impl crate::text::Sink for Buf {
    fn put(&mut self, bytes: &[u8]) {
        self.push(bytes);
    }
}
