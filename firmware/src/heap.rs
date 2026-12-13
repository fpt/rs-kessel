//! The global allocator: first fit over an address-ordered free list, with
//! neighbours merged on free.
//!
//! The VM allocates at load (memory, framebuffer) and a few vectors per frame
//! (the engine's triangle lists, the words, the translation), freeing the
//! same sizes again, so first fit with merging stays unfragmented in practice.
//! Every block is a multiple of 8 bytes and at least 16, and a block is split
//! only when both pieces can stand alone: `dealloc` is told the size it
//! asked for, so a sliver absorbed at alloc time would leak.
//!
//! Single core, and the one interrupt (GPIO edges) never allocates, so there
//! is no lock.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::null_mut;

const MIN: usize = 16;
const ALIGN: usize = 8;

struct Free {
    size: usize,
    next: *mut Free,
}

pub struct Heap {
    head: UnsafeCell<*mut Free>,
    used: UnsafeCell<usize>,
    peak: UnsafeCell<usize>,
    size: UnsafeCell<usize>,
}

unsafe impl Sync for Heap {}

fn round(n: usize) -> usize {
    n.max(MIN).next_multiple_of(ALIGN)
}

impl Heap {
    pub const fn empty() -> Heap {
        Heap {
            head: UnsafeCell::new(null_mut()),
            used: UnsafeCell::new(0),
            peak: UnsafeCell::new(0),
            size: UnsafeCell::new(0),
        }
    }

    /// # Safety
    /// Once, before any allocation, with memory nothing else uses.
    pub unsafe fn init(&self, start: usize, end: usize) {
        let start = start.next_multiple_of(ALIGN);
        let size = (end - start) & !(ALIGN - 1);
        let b = start as *mut Free;
        b.write(Free {
            size,
            next: null_mut(),
        });
        *self.head.get() = b;
        *self.size.get() = size;
    }

    /// Bytes in use, the most ever in use, and the heap's size.
    pub fn stats(&self) -> (usize, usize, usize) {
        unsafe { (*self.used.get(), *self.peak.get(), *self.size.get()) }
    }

    /// Puts `[addr, addr + size)` back, merging with its neighbours.
    unsafe fn insert(&self, addr: usize, size: usize) {
        let mut prev: *mut Free = null_mut();
        let mut cur = *self.head.get();
        while !cur.is_null() && (cur as usize) < addr {
            prev = cur;
            cur = (*cur).next;
        }
        let b = addr as *mut Free;
        b.write(Free { size, next: cur });
        // Merge with the next block.
        if !cur.is_null() && addr + size == cur as usize {
            (*b).size += (*cur).size;
            (*b).next = (*cur).next;
        }
        // Merge with the previous one.
        if !prev.is_null() && prev as usize + (*prev).size == addr {
            (*prev).size += (*b).size;
            (*prev).next = (*b).next;
        } else if prev.is_null() {
            *self.head.get() = b;
        } else {
            (*prev).next = b;
        }
    }
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = round(layout.size());
        let align = layout.align().max(ALIGN);
        let mut prev: *mut Free = null_mut();
        let mut cur = *self.head.get();
        while !cur.is_null() {
            let a = cur as usize;
            let s = (*cur).size;
            let mut start = a.next_multiple_of(align);
            if start != a && start - a < MIN {
                start = (a + MIN).next_multiple_of(align);
            }
            let end = start + size;
            let fits = end <= a + s;
            let tail = (a + s).saturating_sub(end);
            if fits && (tail == 0 || tail >= MIN) {
                let next = (*cur).next;
                if prev.is_null() {
                    *self.head.get() = next;
                } else {
                    (*prev).next = next;
                }
                if start != a {
                    self.insert(a, start - a);
                }
                if tail != 0 {
                    self.insert(end, tail);
                }
                let used = &mut *self.used.get();
                *used += size;
                let peak = &mut *self.peak.get();
                *peak = (*peak).max(*used);
                return start as *mut u8;
            }
            prev = cur;
            cur = (*cur).next;
        }
        null_mut()
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let size = round(layout.size());
        *self.used.get() -= size;
        self.insert(ptr as usize, size);
    }
}
