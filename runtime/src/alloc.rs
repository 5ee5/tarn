//! The allocator: size classes carved out of aligned chunks.
//!
//! Memory comes from the system in regions that are cut into chunks of
//! [`CHUNK`] bytes, aligned to their size. A chunk holds blocks of one size
//! and starts with that size, so freeing needs only the pointer: mask it to
//! find the chunk, read the size, push the block on that size's free list.
//! Requests too large for a chunk get pages of their own, which start with
//! their length and are given back to the system when freed. Such a block
//! lies 8 bytes after a multiple of 16 and a block of a chunk never does:
//! that is how the two are told apart.

use crate::fail;
use crate::global::Global;
use crate::os;

const CHUNK: usize = os::CHUNK;
/// Space kept at the start of each chunk for its header; also the alignment
/// of every block.
const HEAD: usize = 16;
/// Sizes up to this are multiples of 16; above it they grow by half steps.
const SMALL: usize = 1024;
/// The largest block a chunk is cut into; eight fit.
const LARGEST: usize = CHUNK / 8;
/// Room for the classes of the largest chunk there is (256 KiB).
const CLASSES: usize = SMALL / 16 + 10;
const _: () = assert!(LARGEST <= 32768 && LARGEST > SMALL && CHUNK.is_power_of_two());

#[repr(C)]
struct ChunkHead {
    /// Size of the blocks in this chunk.
    size: usize,
    _pad: usize,
}

/// What pages of their own start with: how many bytes they are.
const OWN_HEAD: usize = 8;

/// Whether the block at `p` has pages of its own.
fn own_pages(p: *mut u8) -> bool {
    p as usize & 8 != 0
}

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
    // 1536, 2048, 3072, 4096, ... up to LARGEST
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
            let start = os::map_aligned(os::REGION, CHUNK);
            if start.is_null() {
                fail::out_of_memory();
            }
            state.region = start;
            state.region_end = start.add(os::REGION);
        }
        let chunk = state.region;
        state.region = chunk.add(CHUNK);
        chunk
    }
}

/// Memory for `size` bytes, aligned to 8. Never null.
pub fn alloc(size: usize) -> *mut u8 {
    unsafe {
        let state = &mut *STATE.ptr();
        if size > LARGEST {
            let len = (size + OWN_HEAD).next_multiple_of(4096);
            let pages = os::map(len);
            if pages.is_null() {
                fail::out_of_memory();
            }
            *(pages as *mut usize) = len;
            return pages.add(OWN_HEAD);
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
        if own_pages(p) {
            let pages = p.sub(OWN_HEAD);
            os::unmap(pages, *(pages as *const usize));
            return;
        }
        let head = ((p as usize) & !(CHUNK - 1)) as *mut ChunkHead;
        let state = &mut *STATE.ptr();
        let (index, _) = class_of((*head).size);
        let class = &mut state.classes[index];
        *(p as *mut *mut u8) = class.free;
        class.free = p;
    }
}

/// How many bytes the block at `p` can hold.
pub fn capacity(p: *mut u8) -> usize {
    unsafe {
        if own_pages(p) {
            return *(p.sub(OWN_HEAD) as *const usize) - OWN_HEAD;
        }
        let head = ((p as usize) & !(CHUNK - 1)) as *mut ChunkHead;
        (*head).size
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
