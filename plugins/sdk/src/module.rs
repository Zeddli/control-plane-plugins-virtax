//! The side of a plugin that faces the host, in a module alone: its memory,
//! the functions the host calls and those it has.

use alloc::alloc::{GlobalAlloc, Layout};
use alloc::string::String;
use alloc::vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use lockstep_types::names;

use crate::{Cluster, Place, Worker};

const PAGE: usize = 64 << 10;

unsafe extern "C" {
    /// Where the linker's own data ends: an address, and nothing is there.
    static __heap_base: u8;
}

/// Memory that is handed out from one end to the other. Every call of a hook
/// has a memory of its own, so nothing is ever given back but what was taken
/// last, which is what a vector that grows does.
struct Bump {
    /// Where the next is taken from; zero before the first.
    next: AtomicUsize,
}

#[global_allocator]
static MEMORY: Bump = Bump {
    next: AtomicUsize::new(0),
};

impl Bump {
    fn next(&self) -> usize {
        match self.next.load(Ordering::Relaxed) {
            0 => (&raw const __heap_base).addr(),
            next => next,
        }
    }

    /// Takes the memory up to `end`, if the module has that much.
    fn take(&self, end: Option<usize>) -> bool {
        let whole = core::arch::wasm32::memory_size::<0>() * PAGE;
        match end {
            Some(end) if end <= whole => {
                self.next.store(end, Ordering::Relaxed);
                true
            }
            _ => false,
        }
    }
}

// SAFETY: what is handed out lies between the end of the linker's data and
// the end of the module's memory, is aligned as asked, and is never handed
// out twice: `next` only goes back past what was handed out last, once that
// is given back. A module has one thread.
unsafe impl GlobalAlloc for Bump {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let at = self.next().next_multiple_of(layout.align());
        match self.take(at.checked_add(layout.size())) {
            true => core::ptr::with_exposed_provenance_mut(at),
            false => core::ptr::null_mut(),
        }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if at.addr() + layout.size() == self.next() {
            self.next.store(at.addr(), Ordering::Relaxed);
        }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if at.addr() + layout.size() == self.next() {
            return match self.take(at.addr().checked_add(size)) {
                true => at,
                false => core::ptr::null_mut(),
            };
        }
        if size <= layout.size() {
            return at;
        }
        // SAFETY: the caller's promises for `realloc` are those for an
        // `alloc` of `size` bytes, aligned as `layout` is.
        let made = unsafe { self.alloc(Layout::from_size_align_unchecked(size, layout.align())) };
        if !made.is_null() {
            // SAFETY: `at` has `layout.size()` bytes, `made` has more, and
            // they were handed out apart.
            unsafe { core::ptr::copy_nonoverlapping(at, made, layout.size()) };
        }
        made
    }
}

/// A plugin that panics is stopped, and what follows is up to virtax: a
/// failure of `place` leaves the choice to the next plugin.
#[panic_handler]
fn panicked(_: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

mod host {
    #[link(wasm_import_module = "virtax")]
    unsafe extern "C" {
        /// [`lockstep_types::names::CONFIG_GET`].
        pub fn config_get(key: *const u8, key_length: usize, into: *mut u8, room: usize) -> i32;
    }
}

/// Room for `length` bytes of input: its address, or 0 when there is none.
#[must_use]
pub fn alloc(length: usize) -> usize {
    // Eight, so that the input's numbers lie where they are read best.
    let Ok(layout) = Layout::from_size_align(length.max(1), 8) else {
        return 0;
    };
    // SAFETY: the layout has a size.
    unsafe { alloc::alloc::alloc(layout) }.expose_provenance()
}

/// Asks `hook` about the input at `at` and says which worker it chose.
#[must_use]
pub fn place(
    at: usize,
    length: usize,
    hook: for<'a, 'b> fn(&'b Place<'a>, &'b Cluster) -> Option<Worker<'a>>,
) -> i32 {
    // SAFETY: the host wrote `length` bytes at `at`, which [`alloc`] gave it,
    // and nothing writes there while the hook runs.
    let input = unsafe {
        core::slice::from_raw_parts(core::ptr::with_exposed_provenance::<u8>(at), length)
    };
    let Some(asked) = Place::read(input) else {
        // The host checked the abi, so it wrote no other layout.
        core::arch::wasm32::unreachable()
    };
    hook(&asked, &Cluster::default())
        .and_then(|worker| i32::try_from(worker.position()).ok())
        .unwrap_or(names::NONE)
}

/// The setting `key`: read into a room that is enough for most, and again
/// into one of its own length when it was not.
pub(crate) fn setting(key: &str) -> Option<String> {
    let mut room = vec![0; 256];
    loop {
        // SAFETY: the key and the room are where they are said to be, for the
        // whole call, and as long as they are said to be.
        let length =
            unsafe { host::config_get(key.as_ptr(), key.len(), room.as_mut_ptr(), room.len()) };
        let length = usize::try_from(length).ok()?;
        if length <= room.len() {
            room.truncate(length);
            return String::from_utf8(room).ok();
        }
        room = vec![0; length];
    }
}
