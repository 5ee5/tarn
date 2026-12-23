//! Lists.

use crate::alloc;
use crate::fail;
use crate::obj::{self, Desc, List, each_ref, tarn_decref, tarn_incref};

/// How many words an element of the list is.
fn words(list: &List) -> usize {
    unsafe { (*list.head.desc).elem().words }
}

/// A new empty list with room for `cap` elements.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_new(desc: *const Desc, cap: usize) -> *mut List {
    let list = obj::new(desc, core::mem::size_of::<List>()) as *mut List;
    unsafe {
        let words = (*desc).elem().words;
        (*list).len = 0;
        (*list).cap = cap;
        (*list).items = if cap == 0 {
            core::ptr::null_mut()
        } else {
            alloc::alloc(cap * 8 * words) as *mut i64
        };
    }
    list
}

/// A new list of `count` elements, each of them the value at `item`: one
/// block, filled once, and `count` references to each counted part of the
/// value taken in one step.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tarn_list_copies(
    desc: *const Desc,
    count: usize,
    item: *const u64,
) -> *mut List {
    unsafe {
        let elem = (*desc).elem();
        let words = elem.words;
        // A count that no memory could hold must not wrap to a small one.
        if count > isize::MAX as usize / (8 * words) {
            fail::out_of_memory();
        }
        let list = tarn_list_new(desc, count);
        let items = (*list).items as *mut u64;
        if words == 1 {
            let v = *item;
            for i in 0..count {
                *items.add(i) = v;
            }
        } else {
            for i in 0..count {
                core::ptr::copy_nonoverlapping(item, items.add(i * words), words);
            }
        }
        if count != 0 {
            each_ref(elem, item, &mut |v| obj::add_refs(v, count as i64));
        }
        (*list).len = count;
        list
    }
}

fn counted(list: &List) -> bool {
    unsafe { (*list.head.desc).elem().counted() }
}

/// Makes room for one more element of `words` words.
#[inline(always)]
fn room(list: &mut List, words: usize) {
    if list.len == list.cap {
        grow(list, words);
    }
}

#[cold]
#[inline(never)]
fn grow(list: &mut List, words: usize) {
    let cap = if list.cap == 0 { 4 } else { list.cap * 2 };
    let items = alloc::alloc(cap * 8 * words) as *mut i64;
    unsafe {
        if !list.items.is_null() {
            core::ptr::copy_nonoverlapping(list.items, items, list.len * words);
            alloc::free(list.items as *mut u8);
        }
    }
    list.items = items;
    list.cap = cap;
}

/// Appends `item`, which the caller keeps its own reference to. For lists
/// whose elements are one word.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_push(list: &mut List, item: i64) {
    room(list, 1);
    if counted(list) {
        tarn_incref(item as u64);
    }
    unsafe {
        *list.items.add(list.len) = item;
    }
    list.len += 1;
}

/// Where the next element goes: the caller writes its words there, with
/// references of the list's own, and then counts it in.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_reserve(list: &mut List) -> *mut i64 {
    let words = words(list);
    room(list, words);
    unsafe { list.items.add(list.len * words) }
}

/// Removes the last element and hands its reference to the caller. For
/// lists whose elements are one word.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_take_last(list: &mut List) -> i64 {
    if list.len == 0 {
        fail::fail(0, b"internal error: `take_last` on an empty list");
    }
    list.len -= 1;
    unsafe { *list.items.add(list.len) }
}

/// Removes the last element and says where its words still are: the
/// caller reads them, and has their references.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_drop_last(list: &mut List) -> *mut i64 {
    if list.len == 0 {
        fail::fail(0, b"internal error: `take_last` on an empty list");
    }
    list.len -= 1;
    unsafe { list.items.add(list.len * words(list)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_truncate(list: &mut List, len: i64) {
    let keep = (len.max(0) as usize).min(list.len);
    let (old, items) = (list.len, list.items as *const u64);
    // The list is in its final state before any element is released:
    // releasing runs no code of the program, but be safe.
    list.len = keep;
    if counted(list) {
        let elem = unsafe { (*list.head.desc).elem() };
        for i in keep..old {
            unsafe {
                each_ref(elem, items.add(i * elem.words), &mut |v| tarn_decref(v));
            }
        }
    }
}
