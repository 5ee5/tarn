//! Lists.

use crate::alloc;
use crate::fail;
use crate::obj::{self, Desc, List, tarn_decref, tarn_incref};

/// A new empty list with room for `cap` elements.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_new(desc: *const Desc, cap: usize) -> *mut List {
    let list = obj::new(desc, core::mem::size_of::<List>()) as *mut List;
    unsafe {
        (*list).len = 0;
        (*list).cap = cap;
        (*list).items = if cap == 0 {
            core::ptr::null_mut()
        } else {
            alloc::alloc(cap * 8) as *mut i64
        };
    }
    list
}

fn counted(list: &List) -> bool {
    unsafe { (*list.head.desc).elem().counted() }
}

/// Appends `item`, which the caller keeps its own reference to.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_push(list: &mut List, item: i64) {
    if list.len == list.cap {
        let cap = if list.cap == 0 { 4 } else { list.cap * 2 };
        let items = alloc::alloc(cap * 8) as *mut i64;
        unsafe {
            if !list.items.is_null() {
                core::ptr::copy_nonoverlapping(list.items, items, list.len);
                alloc::free(list.items as *mut u8);
            }
        }
        list.items = items;
        list.cap = cap;
    }
    if counted(list) {
        tarn_incref(item as u64);
    }
    unsafe {
        *list.items.add(list.len) = item;
    }
    list.len += 1;
}

/// Removes the last element and hands its reference to the caller.
#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_take_last(list: &mut List) -> i64 {
    if list.len == 0 {
        fail::fail(0, b"internal error: `take_last` on an empty list");
    }
    list.len -= 1;
    unsafe { *list.items.add(list.len) }
}

#[unsafe(no_mangle)]
pub extern "C" fn tarn_list_truncate(list: &mut List, len: i64) {
    let keep = (len.max(0) as usize).min(list.len);
    let (old, items) = (list.len, list.items);
    // The list is in its final state before any element is released:
    // releasing runs no code of the program, but be safe.
    list.len = keep;
    if counted(list) {
        for i in keep..old {
            tarn_decref(unsafe { *items.add(i) } as u64);
        }
    }
}
