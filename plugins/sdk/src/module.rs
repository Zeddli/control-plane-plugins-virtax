//! The side of a plugin that faces the host, in a module alone: its memory,
//! the functions the host calls and those it has.

use alloc::alloc::{GlobalAlloc, Layout};
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

use lockstep_types::{
    Admit, Call, Events, Init, Kind, Level, Query, Read, Scan, Total, names, packed,
};
use prost::Message;

use crate::{Answer, Cluster, Place, Verdict, Worker};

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

/// Copies `length` bytes, eight at a time wherever they lie, which costs
/// WebAssembly nothing. What Rust brings for a module goes one by one where
/// the two do not lie alike, and a plugin pays for each: thirty times as much
/// for a name.
///
/// # Safety
///
/// As for the function of this name in C.
#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, length: usize) -> *mut c_void {
    /// Copies the `T` that begins at `at`.
    ///
    /// # Safety
    ///
    /// All of it lies within what is copied.
    #[inline(always)]
    unsafe fn copy<T>(to: *mut u8, from: *const u8, at: usize) {
        // SAFETY: the caller's promise, and no place need be aligned.
        unsafe {
            let part = from.add(at).cast::<T>().read_unaligned();
            to.add(at).cast::<T>().write_unaligned(part);
        }
    }
    let (into, from) = (to.cast::<u8>(), from.cast::<u8>());
    // SAFETY: each ends at `length` at the latest. The last of a length that
    // is no multiple lies over what was copied before it, with the same bytes.
    unsafe {
        match length {
            0 => {}
            1..4 => {
                copy::<u8>(into, from, 0);
                copy::<u8>(into, from, length / 2);
                copy::<u8>(into, from, length - 1);
            }
            4..8 => {
                copy::<u32>(into, from, 0);
                copy::<u32>(into, from, length - 4);
            }
            _ => {
                let mut at = 0;
                while at < length - 8 {
                    copy::<u64>(into, from, at);
                    at += 8;
                }
                copy::<u64>(into, from, length - 8);
            }
        }
    }
    to
}

/// Which of two texts of `length` bytes comes first, eight at a time as
/// [`memcpy`] goes.
///
/// # Safety
///
/// As for the function of this name in C.
#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(one: *const c_void, other: *const c_void, length: usize) -> i32 {
    let (one, other) = (one.cast::<u8>(), other.cast::<u8>());
    let mut at = 0;
    while length - at >= 8 {
        // SAFETY: eight more bytes lie within both.
        let parts = unsafe {
            let part = |text: *const u8| text.add(at).cast::<u64>().read_unaligned();
            (part(one), part(other))
        };
        if parts.0 != parts.1 {
            break;
        }
        at += 8;
    }
    while at < length {
        // SAFETY: `at` lies within both.
        let bytes = unsafe { (*one.add(at), *other.add(at)) };
        if bytes.0 != bytes.1 {
            return i32::from(bytes.0) - i32::from(bytes.1);
        }
        at += 1;
    }
    0
}

/// A plugin that panics is stopped, and what follows is up to virtax: a
/// failure of `place` leaves the choice to the next plugin, and one of `admit`
/// refuses the change.
#[panic_handler]
fn panicked(_: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

mod host {
    #[link(wasm_import_module = "virtax")]
    unsafe extern "C" {
        /// [`lockstep_types::names::CONFIG_GET`], and each of the others
        /// under its own name there.
        pub fn config_get(key: *const u8, key_length: usize, into: *mut u8, room: usize) -> i32;
        pub fn get(kind: i32, id: *const u8, id_length: usize, into: *mut u8, room: usize) -> i32;
        pub fn list(
            kind: i32,
            query: *const u8,
            query_length: usize,
            into: *mut u8,
            room: usize,
        ) -> i32;
        pub fn total(
            key: *const u8,
            key_length: usize,
            value: *const u8,
            value_length: usize,
            into: *mut u8,
            room: usize,
        ) -> i32;
        pub fn kv_get(key: *const u8, key_length: usize, into: *mut u8, room: usize) -> i32;
        pub fn kv_scan(query: *const u8, query_length: usize, into: *mut u8, room: usize) -> i32;
        pub fn kv_put(
            key: *const u8,
            key_length: usize,
            value: *const u8,
            value_length: usize,
        ) -> i32;
        pub fn kv_delete(key: *const u8, key_length: usize) -> i32;
        pub fn log(level: i32, text: *const u8, length: usize);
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

/// The input the host wrote.
fn input<'a>(at: usize, length: usize) -> &'a [u8] {
    // SAFETY: the host wrote `length` bytes at `at`, which [`alloc`] gave it,
    // and nothing writes there while the hook runs, which is all the module's
    // life.
    unsafe { core::slice::from_raw_parts(core::ptr::with_exposed_provenance::<u8>(at), length) }
}

/// The host checked the abi, so it wrote nothing this module cannot read.
fn read<M: Read>(bytes: &[u8]) -> M {
    // SAFETY: what is read here is what the host wrote, and it writes a
    // message as `prost` encodes it, whose texts are strings of Rust.
    let read = unsafe { M::read(bytes) };
    read.unwrap_or_else(|| core::arch::wasm32::unreachable())
}

/// Asks `hook` about the input at `at` and says which worker it chose.
#[must_use]
pub fn place(
    at: usize,
    length: usize,
    hook: for<'a, 'b> fn(&'b Place<'a>, &'b Cluster) -> Option<Worker<'a>>,
) -> i32 {
    let Some(asked) = Place::read(input(at, length)) else {
        core::arch::wasm32::unreachable()
    };
    hook(&asked, &Cluster::default())
        .and_then(|worker| i32::try_from(worker.position()).ok())
        .unwrap_or(names::NONE)
}

/// Asks `hook` whether the plugin can go by its settings.
#[must_use]
pub fn init(at: usize, length: usize, hook: fn(&Init, &Cluster) -> Verdict) -> i64 {
    answer(&hook(&read(input(at, length)), &Cluster::default()).told())
}

/// Asks `hook` whether a change may stand.
#[must_use]
pub fn admit(at: usize, length: usize, hook: fn(&Admit, &Cluster) -> Verdict) -> i64 {
    answer(&hook(&read(input(at, length)), &Cluster::default()).told())
}

/// Tells `hook` of a change that was made.
pub fn event(at: usize, length: usize, hook: fn(&Events, &Cluster)) {
    hook(&read(input(at, length)), &Cluster::default());
}

/// Does the call of these that is asked for: virtax asks for none that the
/// manifest does not name.
#[must_use]
pub fn call(
    at: usize,
    length: usize,
    calls: &[(&str, fn(&Call, &Cluster) -> Result<Answer, String>)],
) -> i64 {
    let call: Call = read(input(at, length));
    let Some((_, does)) = calls.iter().find(|(name, _)| *name == call.name) else {
        core::arch::wasm32::unreachable()
    };
    answer(&Answer::told(does(&call, &Cluster::default())))
}

/// Leaves `answer` where the host reads it, and says where.
fn answer(answer: &impl Message) -> i64 {
    let answer = answer.encode_to_vec().leak();
    // An address and a length in this module have 32 bits.
    #[expect(clippy::cast_possible_truncation, reason = "they have no more")]
    let answer = packed(
        answer.as_ptr().expose_provenance() as u32,
        answer.len() as u32,
    );
    answer
}

/// Reads what `ask` answers: into a room that is enough for most, and again
/// into one of its own length when it was not. None when it answers that
/// there is nothing.
fn answered(room: usize, ask: impl Fn(*mut u8, usize) -> i32) -> Option<Vec<u8>> {
    let mut answer: Vec<u8> = Vec::with_capacity(room);
    loop {
        let length = usize::try_from(ask(answer.as_mut_ptr(), answer.capacity())).ok()?;
        if length <= answer.capacity() {
            // SAFETY: the host wrote as many bytes as it says when they fit,
            // and they do.
            unsafe { answer.set_len(length) };
            // It was handed out last, so what it does not need is given back.
            answer.shrink_to_fit();
            return Some(answer);
        }
        // Given back first, the new one can have its place.
        drop(answer);
        answer = Vec::with_capacity(length);
    }
}

/// Has `ask` write a page into `page`, and into the memory of the page before
/// it where that was a long one: a list of any length then takes up that of a
/// few pages.
fn listed(page: &mut Vec<u8>, ask: impl Fn(*mut u8, usize) -> i32) {
    page.clear();
    let mut room = ROOM_OF_A_PAGE;
    loop {
        if page.capacity() < room {
            // Given back first, the new one can have its place.
            *page = Vec::new();
            page.reserve_exact(room);
        }
        let Ok(length) = usize::try_from(ask(page.as_mut_ptr(), page.capacity())) else {
            // There always is one, and be it empty.
            core::arch::wasm32::unreachable()
        };
        if length <= page.capacity() {
            // SAFETY: as in [`answered`].
            unsafe { page.set_len(length) };
            if length < room / 4 {
                page.shrink_to_fit();
            }
            return;
        }
        room = length;
    }
}

/// Room for one thing or one row, and for a page of them, which is as long as
/// the host makes one but for a last thing that is long itself. An answer
/// that has too little costs as much as one that fits, and is asked for again.
const ROOM: usize = 4 << 10;
const ROOM_OF_A_PAGE: usize = 72 << 10;

/// What a cluster answers in a module: what the host says.
#[expect(
    clippy::unused_self,
    reason = "whom it asks is the host, and only a hook has a cluster to ask"
)]
impl Cluster {
    pub(crate) fn read_setting(&self, key: &str) -> Option<String> {
        let setting = answered(ROOM, |into, room| {
            // SAFETY: the key and the room are where they are said to be, as
            // long as they are said to be, for the whole call. The same holds
            // of every call of the host below.
            unsafe { host::config_get(key.as_ptr(), key.len(), into, room) }
        })?;
        String::from_utf8(setting).ok()
    }

    pub(crate) fn read_total(&self, key: &str, value: &str) -> Total {
        let total = answered(ROOM, |into, room| {
            // SAFETY: as in [`Self::read_setting`].
            unsafe {
                host::total(
                    key.as_ptr(),
                    key.len(),
                    value.as_ptr(),
                    value.len(),
                    into,
                    room,
                )
            }
        });
        decoded(total)
    }

    pub(crate) fn read_thing(&self, kind: Kind, id: &str) -> Option<Vec<u8>> {
        answered(ROOM, |into, room| {
            // SAFETY: as in [`Self::read_setting`].
            unsafe { host::get(kind as i32, id.as_ptr(), id.len(), into, room) }
        })
    }

    /// Writes a [`Page`](lockstep_types::Page) into `page`.
    pub(crate) fn read_page(&self, kind: Kind, query: &Query, page: &mut Vec<u8>) {
        let query = query.encode_to_vec();
        listed(page, |into, room| {
            // SAFETY: as in [`Self::read_setting`].
            unsafe { host::list(kind as i32, query.as_ptr(), query.len(), into, room) }
        });
    }

    pub(crate) fn read_row(&self, key: &[u8]) -> Option<Vec<u8>> {
        answered(ROOM, |into, room| {
            // SAFETY: as in [`Self::read_setting`].
            unsafe { host::kv_get(key.as_ptr(), key.len(), into, room) }
        })
    }

    /// Writes [`Rows`](lockstep_types::Rows) into `page`.
    pub(crate) fn read_rows(&self, scan: &Scan, page: &mut Vec<u8>) {
        let scan = scan.encode_to_vec();
        listed(page, |into, room| {
            // SAFETY: as in [`Self::read_setting`].
            unsafe { host::kv_scan(scan.as_ptr(), scan.len(), into, room) }
        });
    }

    pub(crate) fn write_row(&self, key: &[u8], value: &[u8]) -> bool {
        // SAFETY: as in [`Self::read_setting`].
        unsafe { host::kv_put(key.as_ptr(), key.len(), value.as_ptr(), value.len()) == 0 }
    }

    pub(crate) fn delete_row(&self, key: &[u8]) -> bool {
        // SAFETY: as in [`Self::read_setting`].
        unsafe { host::kv_delete(key.as_ptr(), key.len()) == 0 }
    }

    pub(crate) fn write_line(&self, level: Level, line: &str) {
        // SAFETY: as in [`Self::read_setting`].
        unsafe { host::log(level as i32, line.as_ptr(), line.len()) }
    }
}

/// The message the host answered, which it always does where this is asked.
fn decoded<M: Read>(answer: Option<Vec<u8>>) -> M {
    read(&answer.unwrap_or_else(|| core::arch::wasm32::unreachable()))
}
