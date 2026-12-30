use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::Path;

use anyhow::{Context, bail};
use virtax_cluster::configuration::PutAway;
use virtax_host_module::Control;
use virtax_machine::{Bytes, HostFile};

const GIB: u64 = 1 << 30;

pub fn reserve(memory: u64) -> u64 {
    (2 * GIB).max(memory / 16)
}

pub fn keep(put_away: &PutAway, memory: u64) -> u64 {
    put_away
        .keep
        .map_or_else(|| memory.saturating_sub(reserve(memory)), |keep| keep.0)
}

/// What a `keep` set in the configuration leaves the host of its `memory`,
/// and the least it should leave ([`reserve`]), when it leaves less: a keep
/// the host cannot spare is taken as given, and the host's kernel may end a
/// vmm, or more, when the module holds that much. None for a keep that
/// leaves enough, and for one not set, which is reckoned from the memory.
pub fn too_little_left(put_away: &PutAway, memory: u64) -> Option<(u64, u64)> {
    let keep = put_away.keep?.0;
    let left = memory.saturating_sub(keep);
    let least = reserve(memory);
    (left < least).then_some((left, least))
}

/// How the file to put memory away in was found at a start with nothing put
/// away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prepared {
    /// A file of the size asked for, every extent of it written, was at the
    /// path, and is kept as it is.
    Kept,
    /// The file was made anew, its room taken and every byte of it written
    /// once, in `took`, for the reason `why`.
    Made {
        why: Remade,
        took: std::time::Duration,
    },
}

/// Why the file to put memory away in was made anew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remade {
    /// No file was at the path.
    Missing,
    /// The file at the path was of another size.
    OtherSize,
    /// The file had extents not written yet, as one whose room was only
    /// taken (fallocate) by a build before has.
    Unwritten,
    /// The file system does not say which of the file's extents are written
    /// (no FIEMAP), so it is written to be sure.
    Unknown,
}

impl Remade {
    pub fn said(self) -> &'static str {
        match self {
            Self::Missing => "no file was at its path",
            Self::OtherSize => "the file at its path was of another size",
            Self::Unwritten => "the file at its path had extents not written yet",
            Self::Unknown => "the file system does not say whether its extents are written",
        }
    }
}

/// The file systems that keep their files in memory, by their statfs type: a
/// file on one is memory itself, and the module's bound on the file's pages in
/// the page cache is spent by the file alone, so nothing is ever put away; a
/// file on hugetlbfs takes no write at all. A file system the kernel shows as
/// on a disk is taken as one, even where that disk is memory (a loop device
/// over a file on tmpfs, a brd ram disk, zram).
const IN_MEMORY: [(u64, &str); 3] = [
    (0x0102_1994, "tmpfs"),
    (0x8584_58f6, "ramfs"),
    (0x9584_58f6, "hugetlbfs"),
];

fn memory_file_system(kind: u64) -> Option<&'static str> {
    IN_MEMORY
        .iter()
        .find(|(magic, _)| *magic == kind)
        .map(|(_, name)| *name)
}

/// The file system `file` is or would be made on, when it keeps its files in memory: that of the file itself when it
/// is there, else of the nearest directory of its path that is there. A file that is a symlink is judged by where it
/// points, there or not, as the module opens it through the link. An overlayfs has its own type and passes, even over
/// a tmpfs: what is under it is not seen.
fn in_memory(file: &Path) -> anyhow::Result<Option<&'static str>> {
    let mut file = file.to_path_buf();
    for _ in 0..40 {
        match std::fs::read_link(&file) {
            Ok(target) => {
                file = file.parent().unwrap_or(Path::new("/")).join(target);
            }
            Err(_) => break,
        }
    }
    let mut there = file.as_path();
    while !there.exists() {
        there = there.parent().unwrap_or(Path::new("/"));
    }
    let path = std::ffi::CString::new(there.as_os_str().as_encoded_bytes())
        .context("the path of the file to put memory away in has a NUL in it")?;
    let mut found = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: path is a NUL-terminated string, and found has room for the statfs it is given.
    if unsafe { libc::statfs(path.as_ptr(), found.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("the file system of {} cannot be told", there.display()));
    }
    // SAFETY: statfs succeeded and filled it.
    let found = unsafe { found.assume_init() };
    #[allow(clippy::unnecessary_cast)]
    Ok(memory_file_system(found.f_type as u64))
}

/// Refuses a file to put memory away in that is not named from /, or that is or would be on a file system that keeps
/// its files in memory: before anything is made, laid or told to the module.
fn refuse_in_memory(file: &Path) -> anyhow::Result<()> {
    if !file.is_absolute() {
        bail!(
            "the file to put memory away in, {}, is not an absolute path: it is named from /, never from the worker's working directory",
            file.display()
        );
    }
    if let Some(memory) = in_memory(file)? {
        bail!(
            "the file to put memory away in, {}, is on {memory}, a file system that keeps its files in memory: nothing put away into it would ever leave memory (its pages never leave the page cache), so a machine would stand still for room; it must be on the worker's disk",
            file.display()
        );
    }
    Ok(())
}

/// Makes the file to put memory away in ready: kept when one of `size` bytes
/// is at `file` already with every extent written, else made anew and
/// written once with zeros. A file whose room is only taken (fallocate) has
/// extents not written yet, and on xfs every write into such a range converts
/// it, a journal transaction at each write's end, which slows putting memory
/// away a lot.
pub fn prepared(file: &Path, size: u64) -> anyhow::Result<Prepared> {
    prepared_waiting(
        file,
        size,
        |why| {
            tracing::info!(file = %file.display(), size, why = why.said(), "{}", writing_said(why));
        },
        |waited| {
            tracing::warn!(file = %file.display(), waited_s = waited.as_secs(), "{}", waiting_said(file, waited));
        },
    )
}

/// As [`prepared`], with `say` told why the file is made anew, before it
/// is: the file locked, nothing of it changed yet; and `waits` told how long
/// the worker has waited for a lock another holds on the file, at once and
/// every [`SAID_WAITING`] while it waits.
fn prepared_waiting(
    file: &Path,
    size: u64,
    say: impl FnOnce(Remade),
    waits: impl FnMut(std::time::Duration),
) -> anyhow::Result<Prepared> {
    refuse_in_memory(file)?;
    let why = match std::fs::metadata(file) {
        Err(_) => Remade::Missing,
        Ok(found) if !found.is_file() || found.len() != size => Remade::OtherSize,
        Ok(_) => match all_written(file, size) {
            Some(true) => return Ok(Prepared::Kept),
            Some(false) => Remade::Unwritten,
            None => Remade::Unknown,
        },
    };
    // Locked before it is said, and while it is made and written: a
    // worker that ends meanwhile lets go of its lock with its last
    // descriptor, so that a lock held is a worker writing the file.
    let _writing = writing(file, waits)?;
    say(why);
    let started = std::time::Instant::now();
    made(file, size)?;
    written(file, size, why)?;
    Ok(Prepared::Made {
        why,
        took: started.elapsed(),
    })
}

/// What a worker says before it makes and writes its file to put memory
/// away in, and why it does: before it begins, as it does not begin until
/// the file is written whole.
pub fn writing_said(why: Remade) -> String {
    format!(
        "the file to put memory away in is made and written once with zeros before the worker begins, as {}; the worker holds a lock on it (flock) while it writes it, and says how far it is every 10 seconds",
        why.said()
    )
}

/// The file to put memory away in, at `file`, opened and locked (flock,
/// exclusive) for its making and writing: made empty when there is none,
/// and left as it is otherwise, for `made` to make anew. The lock goes with
/// the descriptor, when the file is written or the worker ends, however it
/// ends: from outside, a lock held on the file is a worker writing it.
fn writing(
    file: &Path,
    mut waits: impl FnMut(std::time::Duration),
) -> anyhow::Result<std::fs::File> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    // Made, when it is not there, as `made` makes it: its owner's alone,
    // and so is a directory made for it.
    if let Some(directory) = file.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
    }
    let opened = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(file)
        .with_context(|| format!("the file to put memory away in, {}", file.display()))?;
    // Never waited for unsaid: a lock another holds (an installer that
    // looks, a backup) is said at once, and again while it is held.
    let started = std::time::Instant::now();
    let mut said = None::<std::time::Instant>;
    loop {
        // SAFETY: flock takes an open descriptor, and touches nothing else.
        if unsafe { libc::flock(opened.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(opened);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EWOULDBLOCK) {
            return Err(error).with_context(|| {
                format!(
                    "the file to put memory away in, {}, cannot be locked for its writing",
                    file.display()
                )
            });
        }
        if said.is_none_or(|said| said.elapsed() >= SAID_WAITING) {
            said = Some(std::time::Instant::now());
            waits(started.elapsed());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// How often a worker that waits for a lock another holds on its file to
/// put memory away in says so again.
const SAID_WAITING: std::time::Duration = std::time::Duration::from_secs(30);

/// What a worker says while another process holds a lock on its file to put
/// memory away in, having waited `waited`.
fn waiting_said(file: &Path, waited: std::time::Duration) -> String {
    format!(
        "another process holds a lock on the file to put memory away in, {}: the worker waits for it to let go before it writes the file, and does not begin until then; it has waited {} s",
        file.display(),
        waited.as_secs()
    )
}

/// A file's extents as FS_IOC_FIEMAP asks for and answers them.
#[repr(C)]
struct Fiemap {
    start: u64,
    length: u64,
    flags: u32,
    mapped: u32,
    count: u32,
    reserved: u32,
    extents: [FiemapExtent; FIEMAP_EXTENTS],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FiemapExtent {
    logical: u64,
    physical: u64,
    length: u64,
    reserved64: [u64; 2],
    flags: u32,
    reserved: [u32; 3],
}

const FIEMAP_EXTENTS: usize = 256;
/// _IOWR('f', 11, struct fiemap): the size is that of the header alone.
const FS_IOC_FIEMAP: libc::c_ulong = 0xC020_660B;
const FIEMAP_FLAG_SYNC: u32 = 0x1;
const FIEMAP_EXTENT_LAST: u32 = 0x1;
const FIEMAP_EXTENT_UNWRITTEN: u32 = 0x800;

/// Whether the first `size` bytes of `file` are all written: covered by
/// extents with no hole before the first or between two, and none of them
/// only taken (fallocate). None when the file system does not say (no
/// FIEMAP).
fn all_written(file: &Path, size: u64) -> Option<bool> {
    let opened = std::fs::File::open(file).ok()?;
    let empty = FiemapExtent {
        logical: 0,
        physical: 0,
        length: 0,
        reserved64: [0; 2],
        flags: 0,
        reserved: [0; 3],
    };
    let mut start = 0;
    while start < size {
        let mut asked = Box::new(Fiemap {
            start,
            length: size - start,
            flags: FIEMAP_FLAG_SYNC,
            mapped: 0,
            count: FIEMAP_EXTENTS as u32,
            reserved: 0,
            extents: [empty; FIEMAP_EXTENTS],
        });
        // SAFETY: the argument is a fiemap header followed by room for `count` extents, as FS_IOC_FIEMAP takes, and lives through the call.
        let done = unsafe {
            libc::ioctl(
                opened.as_raw_fd(),
                FS_IOC_FIEMAP,
                std::ptr::from_mut(&mut *asked),
            )
        };
        if done != 0 {
            return None;
        }
        let mapped = &asked.extents[..asked.mapped as usize];
        if mapped
            .iter()
            .any(|extent| extent.flags & FIEMAP_EXTENT_UNWRITTEN != 0)
        {
            return Some(false);
        }
        let Some(last) = mapped.last() else {
            return Some(false);
        };
        for extent in mapped {
            if extent.logical > start {
                return Some(false);
            }
            start = start.max(extent.logical.saturating_add(extent.length));
        }
        if last.flags & FIEMAP_EXTENT_LAST != 0 {
            return Some(start >= size);
        }
    }
    Some(true)
}

fn made(file: &Path, size: u64) -> anyhow::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    // A directory made for it is its owner's alone; one there is left.
    if let Some(directory) = file.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
    }
    let made = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(file)
        .with_context(|| format!("the file to put memory away in, {}", file.display()))?;
    let length = i64::try_from(size).context("the file to put memory away in is too large")?;
    // SAFETY: posix_fallocate takes an open descriptor and a range, and touches nothing else.
    let failed = unsafe { libc::posix_fallocate(made.as_raw_fd(), 0, length) };
    if failed != 0 {
        bail!(
            "room for {} cannot be kept in {}: {}",
            size,
            file.display(),
            std::io::Error::from_raw_os_error(failed)
        );
    }
    Ok(())
}

/// How much is written at once when a file to put memory away in is written:
/// large direct writes, as NVMe disks take best.
const WRITTEN_AT_ONCE: usize = 64 << 20;

/// A page-aligned run of zeros, as direct writes need.
#[repr(C, align(4096))]
#[derive(Clone, Copy)]
struct Page([u8; 4096]);

/// Writes every byte of `file`, `size` long, once with zeros, past the page
/// cache where the file system allows it, so as not to crowd out machines'
/// memory, saying how far it is every 10 seconds.
fn written(file: &Path, size: u64, why: Remade) -> anyhow::Result<()> {
    use std::os::unix::fs::{FileExt, OpenOptionsExt};
    let direct = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_DIRECT)
        .open(file);
    let writing = match direct {
        Ok(opened) => opened,
        Err(_) => OpenOptions::new()
            .write(true)
            .open(file)
            .with_context(|| format!("the file to put memory away in, {}", file.display()))?,
    };
    let pages = vec![Page([0; 4096]); WRITTEN_AT_ONCE / 4096];
    // SAFETY: the pages are plain bytes laid out one after the other, live through every use of the slice, and never written through it.
    let zeros: &[u8] =
        unsafe { std::slice::from_raw_parts(pages.as_ptr().cast::<u8>(), WRITTEN_AT_ONCE) };
    let whole = size - size % 4096;
    let started = std::time::Instant::now();
    let mut told = started;
    let mut at = 0;
    while at < whole {
        let length = usize::try_from((whole - at).min(WRITTEN_AT_ONCE as u64))?;
        writing
            .write_all_at(&zeros[..length], at)
            .with_context(|| format!("{} cannot be written at {at}", file.display()))?;
        at += length as u64;
        if told.elapsed() >= std::time::Duration::from_secs(10) {
            told = std::time::Instant::now();
            tracing::info!(file = %file.display(), written = at, size, took_s = started.elapsed().as_secs(), why = why.said(), "the file to put memory away in is being written once, as {}", why.said());
        }
    }
    if whole < size {
        let tail = OpenOptions::new().write(true).open(file)?;
        let length = usize::try_from(size - whole)?;
        tail.write_all_at(&zeros[..length], whole)?;
        tail.sync_data()?;
    }
    writing
        .sync_data()
        .with_context(|| format!("{} cannot be synced", file.display()))?;
    Ok(())
}

/// What came of making the file to put memory away in its owner's alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Private {
    /// Its owner's alone, the worker's, and 0600 already.
    Already,
    /// Made so now: its mode and owner as they were.
    Made { mode: u32, owner: u32 },
    /// It could not be made so, for the reason said: it is used as before.
    Not(String),
}

/// Makes the file to put memory away in its owner's alone, the worker's
/// (root, on a host), and readable and writable by it alone (0600). A link
/// is resolved once, and what it names is opened without following a link:
/// the mode and owner are read and set through that one descriptor, never
/// by a path. What cannot be made so is answered, never refused: a worker
/// that ran with it before starts with it as before.
pub fn made_private(file: &Path) -> Private {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let not = |mode: Option<u32>, why: String| {
        Private::Not(format!(
            "the file to put memory away in, {}{}, can be read by other users of this host and could not be made private: {why}; it is used as before",
            file.display(),
            mode.map_or_else(String::new, |mode| format!(" (mode {mode:04o})"))
        ))
    };
    let named = match std::fs::canonicalize(file) {
        Ok(named) => named,
        Err(error) => return not(None, format!("it does not resolve: {error}")),
    };
    let opened = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&named)
    {
        Ok(opened) => opened,
        Err(error) => return not(None, format!("{} does not open: {error}", named.display())),
    };
    let found = match opened.metadata() {
        Ok(found) => found,
        Err(error) => return not(None, format!("it cannot be looked at: {error}")),
    };
    let (mode, owner) = (found.mode() & 0o7777, found.uid());
    if !found.file_type().is_file() {
        return not(
            Some(mode),
            format!("{} is not a plain file", named.display()),
        );
    }
    // SAFETY: geteuid and getegid take nothing and cannot fail.
    let (worker, group) = unsafe { (libc::geteuid(), libc::getegid()) };
    if mode == 0o600 && owner == worker && found.gid() == group {
        return Private::Already;
    }
    // The mode first: what others may do is taken from them before the
    // owner changes.
    if mode != 0o600 {
        // SAFETY: fchmod takes an open descriptor and a mode, and touches nothing else.
        if unsafe { libc::fchmod(opened.as_raw_fd(), 0o600) } != 0 {
            let error = std::io::Error::last_os_error();
            return not(
                Some(mode),
                format!("its mode cannot be set to 0600: {error}"),
            );
        }
    }
    if (owner, found.gid()) != (worker, group) {
        // SAFETY: fchown takes an open descriptor and ids, and touches nothing else.
        if unsafe { libc::fchown(opened.as_raw_fd(), worker, group) } != 0 {
            let error = std::io::Error::last_os_error();
            return not(
                Some(0o600),
                format!(
                    "its owner cannot be set to the worker's (its mode was {mode:04o}, and is 0600 now): {error}"
                ),
            );
        }
    }
    Private::Made { mode, owner }
}

/// The oldest ABI of the host module a worker that puts memory away runs
/// on: one whose writes make room themselves and say when the file is full.
pub const PUT_AWAY_ABI: u32 = 2;

/// Refuses a worker told to put memory away with no host module loaded, or
/// on one whose ABI is older than [`PUT_AWAY_ABI`], naming where it read the
/// module's ABI and both numbers.
pub fn refuse_an_older_module(abi: Option<u32>) -> anyhow::Result<()> {
    let Some(abi) = abi else {
        anyhow::bail!(
            "[own] put_away is set and no host module is loaded: putting memory away needs the host module, of ABI {PUT_AWAY_ABI} or later"
        );
    };
    anyhow::ensure!(
        abi >= PUT_AWAY_ABI,
        "[own] put_away is set and the loaded host module speaks ABI {abi} ({}, 1 when it says nothing): putting memory away needs ABI {PUT_AWAY_ABI} or later",
        virtax_host_module::ABI_PARAMETER
    );
    Ok(())
}

/// What a worker says at its start of a keep that leaves the host too
/// little ([`too_little_left`]), its memory counted as the kernel's MemTotal,
/// in the installer's words and figures: what the host needs rounded up, the
/// keep it may have rounded down. None for a keep that leaves enough.
pub fn too_little_said(put_away: &PutAway, memory: u64) -> Option<String> {
    let keep = put_away.keep?.0;
    let (_, least) = too_little_left(put_away, memory)?;
    Some(format!(
        "[own] put_away.keep is {} on a host with {} of memory, which leaves the host less than the {} it needs for itself (2 GiB, or a sixteenth of its memory where that is more): give it a keep of at most {}, or leave keep unset; the worker starts all the same",
        in_gib(keep, Round::Near),
        in_gib(memory, Round::Near),
        in_gib(least, Round::Up),
        in_gib(memory.saturating_sub(least), Round::Down)
    ))
}

/// Which way a figure in GiB is taken to a tenth.
#[derive(Debug, Clone, Copy)]
enum Round {
    Near,
    Up,
    Down,
}

/// `bytes` in GiB to a tenth, as the installer says them: "6.3 GiB", and
/// "96 GiB" for a whole number.
fn in_gib(bytes: u64, round: Round) -> String {
    let (scaled, gib) = (u128::from(bytes) * 10, u128::from(GIB));
    let tenths = match round {
        Round::Near => (scaled + gib / 2) / gib,
        Round::Up => scaled.div_ceil(gib),
        Round::Down => scaled / gib,
    };
    match tenths % 10 {
        0 => format!("{} GiB", tenths / 10),
        tenth => format!("{}.{tenth} GiB", tenths / 10),
    }
}

/// The least keep the host module takes: two pages, as one touch of a
/// machine's memory may take two (a page brought back and the copy a write
/// makes of it); under that every touch would wait for ever for room.
pub const LEAST_KEEP: u64 = 2 * virtax_host_module::PAGE;

/// Why a worker with `put_away` on a host of `memory` does not start, when
/// the keep it would give the host module is under [`LEAST_KEEP`]: set so,
/// or worked out from the host's memory, which then is too small for
/// putting memory away at all. In the installer's words and figures.
pub fn too_small_said(put_away: &PutAway, memory: u64) -> Option<String> {
    let kept = keep(put_away, memory);
    if kept >= LEAST_KEEP {
        return None;
    }
    Some(match put_away.keep {
        Some(_) => format!(
            "[own] put_away.keep is {kept} bytes on a host with {} of memory, under the {LEAST_KEEP} bytes the host module takes at the least (two pages: one touch of a machine's memory may take two, and with less every touch would wait for room for ever): give it a larger keep; the worker does not start",
            in_gib(memory, Round::Near)
        ),
        None => format!(
            "[own] put_away is set with no keep on a host with {} of memory, which the host needs for itself ({}: 2 GiB, or a sixteenth of its memory where that is more), so this host is too small for put_away: give it more memory, or set put_away.keep; the worker does not start",
            in_gib(memory, Round::Near),
            in_gib(reserve(memory), Round::Up)
        ),
    })
}

pub fn settle(put_away: &PutAway, memory: u64) -> anyhow::Result<()> {
    // Before anything is made, laid or told to the module.
    if let Some(why) = too_small_said(put_away, memory) {
        bail!("{why}");
    }
    if let Some(said) = too_little_said(put_away, memory) {
        tracing::warn!("{said}");
    }
    refuse_in_memory(&put_away.file)?;
    refuse_an_older_module(
        virtax_host_module::module_abi().context("the host module's ABI does not read")?,
    )?;
    let control = Control::open().context("the host module's control device does not open")?;
    let held = control
        .held()
        .context("the host module does not say what it holds")?;
    match held.put_away.0 + held.room.0 {
        0 => prepared_and_said(put_away)?,
        _ if written_again(
            held.put_away.0,
            all_written(&put_away.file, put_away.size.0),
            std::fs::metadata(&put_away.file).is_ok_and(|found| found.len() == put_away.size.0),
        ) =>
        {
            match control.put_away(None, None) {
                Ok(_) => {
                    tracing::info!(
                        file = %put_away.file.display(),
                        "the host module holds the file with nothing put away, and the file is not written through or is of another size: the module's putting away is turned off while the file is written once"
                    );
                    prepared_and_said(put_away)?;
                }
                Err(error) => tracing::warn!(
                    file = %put_away.file.display(),
                    "the host module holds a file not written through, and its putting away cannot be turned off to write it ({error}): it is left as it is"
                ),
            }
        }
        _ => tracing::info!(
            file = %put_away.file.display(),
            put_away = held.put_away.0,
            "the host module puts memory away already; its file is left as it is"
        ),
    }
    // Whoever made it, before anything is put away into it.
    match made_private(&put_away.file) {
        Private::Already => {}
        Private::Made { mode, owner } => tracing::info!(
            file = %put_away.file.display(),
            mode = format!("{mode:04o}"),
            owner,
            "the file to put memory away in is made readable and writable by the worker alone (0600)"
        ),
        Private::Not(why) => tracing::error!(file = %put_away.file.display(), "{why}"),
    }
    let keep = keep(put_away, memory);
    let keeping = control
        .put_away(
            Some(&HostFile::from(put_away.file.clone())),
            Some(Bytes(keep)),
        )
        .map_err(|error| anyhow::anyhow!("the host module does not put memory away: {error}"))??;
    tracing::info!(
        file = %put_away.file.display(),
        keep,
        room = keeping.room.0,
        "machines' memory beyond what they may hold is put away"
    );
    Ok(())
}

/// Makes the file ready (see [`prepared`]) and says how it was found.
fn prepared_and_said(put_away: &PutAway) -> anyhow::Result<()> {
    match prepared(&put_away.file, put_away.size.0)? {
        Prepared::Kept => tracing::info!(
            file = %put_away.file.display(),
            size = put_away.size.0,
            "the file to put memory away in is kept as it was: a file of its size is at its path, written already"
        ),
        Prepared::Made { why, took } => tracing::info!(
            file = %put_away.file.display(),
            size = put_away.size.0,
            why = why.said(),
            took_s = took.as_secs(),
            "the file to put memory away in is made and written once with zeros"
        ),
    }
    Ok(())
}

/// Whether a file the host module holds already is written again at a
/// start: only with nothing put away in it (the module's putting away is
/// turned off for the write, and nothing of it is lost), and only when it
/// is of another size or has extents not written yet. A file system that
/// does not say (no FIEMAP) leaves it as it is, so that no restart writes
/// the whole file again.
fn written_again(put_away: u64, written: Option<bool>, its_size: bool) -> bool {
    put_away == 0 && (written == Some(false) || !its_size)
}

/// A worker whose configuration puts no memory away turns the host module's
/// putting away off, if a configuration before had it on and nothing is put
/// away; with pages put away still, it says so and leaves the module as it
/// is, as those pages come back only as their machines touch them or end.
pub fn stop_if_unused() {
    let Ok(control) = Control::open() else {
        return;
    };
    let Ok(held) = control.held() else {
        return;
    };
    if held.put_away.0 + held.room.0 == 0 {
        return;
    }
    if held.put_away.0 != 0 {
        tracing::warn!(
            put_away = held.put_away.0,
            "this worker's configuration puts no memory away, and the host module still holds pages put away: it goes on putting memory away until they are all back, and is turned off at a start after that"
        );
        return;
    }
    match control.put_away(None, None) {
        Ok(_) => tracing::info!(
            "this worker's configuration puts no memory away: the host module no longer does"
        ),
        Err(error) => tracing::warn!(
            "this worker's configuration puts no memory away, and the host module goes on: {error}"
        ),
    }
}

pub fn held() -> Option<(u64, u64)> {
    let held = Control::open().and_then(|control| control.held()).ok()?;
    Some((held.put_away.0, held.room.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use virtax_cluster::configuration::Size;

    #[test]
    fn a_worker_keeps_two_gib_or_a_sixteenth_of_its_memory_for_itself_unless_told_how_much_machines_may_hold()
     {
        let put_away = |keep| PutAway {
            file: "/var/lib/virtax/put-away".into(),
            size: Size(64 * GIB),
            keep,
        };
        assert_eq!(keep(&put_away(None), 16 * GIB), 14 * GIB);
        assert_eq!(keep(&put_away(None), 512 * GIB), 480 * GIB);
        assert_eq!(keep(&put_away(Some(Size(100 * GIB))), 512 * GIB), 100 * GIB);
    }

    /// A keep set in the configuration that leaves the host less than it
    /// should keep for itself is said, with both figures: public 3010's 4 GiB
    /// host with keep = "3GiB" leaves 1 GiB of the 2 GiB. One that leaves
    /// enough, and one not set, are not.
    #[test]
    fn a_keep_that_leaves_the_host_less_than_it_should_keep_is_said_with_both_figures() {
        let put_away = |keep| PutAway {
            file: "/var/lib/virtax/put-away".into(),
            size: Size(8 * GIB),
            keep,
        };
        assert_eq!(
            too_little_left(&put_away(Some(Size(3 * GIB))), 4 * GIB),
            Some((GIB, 2 * GIB)),
            "public 3010's host"
        );
        assert_eq!(
            too_little_left(&put_away(Some(Size(62 * GIB))), 64 * GIB),
            Some((2 * GIB, 4 * GIB)),
            "a sixteenth of 64 GiB is the larger"
        );
        assert_eq!(
            too_little_left(&put_away(Some(Size(2 * GIB))), 4 * GIB),
            None
        );
        assert_eq!(
            too_little_left(&put_away(Some(Size(6 * GIB))), 4 * GIB),
            Some((0, 2 * GIB))
        );
        assert_eq!(
            too_little_left(&put_away(None), 4 * GIB),
            None,
            "reckoned, not set"
        );
    }

    /// The worker says it in the installer's words and figures.
    #[test]
    fn a_keep_that_leaves_too_little_is_said_as_the_installer_says_it() {
        let put_away = PutAway {
            file: "/var/lib/virtax/put-away".into(),
            size: Size(8 * GIB),
            keep: Some(Size(96 * GIB)),
        };
        assert_eq!(
            too_little_said(&put_away, 100 * GIB).as_deref(),
            Some(
                "[own] put_away.keep is 96 GiB on a host with 100 GiB of memory, which leaves the host less than the 6.3 GiB it needs for itself (2 GiB, or a sixteenth of its memory where that is more): give it a keep of at most 93.7 GiB, or leave keep unset; the worker starts all the same"
            )
        );
    }

    #[test]
    fn a_worker_s_own_configuration_says_where_and_how_much_memory_is_put_away() {
        let put_away = |line: &str| -> Result<Option<PutAway>, toml::de::Error> {
            let configuration: virtax_cluster::Configuration = toml::from_str(&format!(
                r#"
                [common]
                controls = [{{ name = "ctl-0", at = "127.0.0.1" }}]
                kek = "a test kek"
                node_key = "a test node key"

                [own]
                name = "worker-0"
                at = "127.0.0.1"
                {line}
                "#
            ))?;
            Ok(configuration.own.put_away)
        };
        assert_eq!(put_away("").unwrap(), None);
        assert_eq!(
            put_away(r#"put_away = { file = "/var/lib/virtax/away", size = "64G" }"#).unwrap(),
            Some(PutAway {
                file: "/var/lib/virtax/away".into(),
                size: Size(64 * GIB),
                keep: None,
            })
        );
        assert_eq!(
            put_away(r#"put_away = { file = "/away", size = 1073741824, keep = "512MiB" }"#)
                .unwrap()
                .map(|put_away| (put_away.size, put_away.keep)),
            Some((Size(GIB), Some(Size(512 << 20))))
        );
        assert!(put_away(r#"put_away = { file = "/away", size = "lots" }"#).is_err());
        assert!(put_away(r#"put_away = { file = "/away" }"#).is_err());
    }
}

#[cfg(test)]
mod in_memory_tests {
    use super::*;

    #[test]
    fn tmpfs_ramfs_and_hugetlbfs_are_told_by_their_type_and_no_other_is() {
        assert_eq!(memory_file_system(0x0102_1994), Some("tmpfs"));
        assert_eq!(memory_file_system(0x8584_58f6), Some("ramfs"));
        assert_eq!(memory_file_system(0x9584_58f6), Some("hugetlbfs"));
        for disk in [0xef53_u64, 0x5846_5342, 0x9123_683e] {
            assert_eq!(
                memory_file_system(disk),
                None,
                "{disk:#x} (ext4, xfs, btrfs)"
            );
        }
    }

    fn on_tmpfs() -> Option<tempfile::TempDir> {
        let shm = tempfile::tempdir_in("/dev/shm").ok()?;
        (in_memory(&shm.path().join("x")).ok().flatten() == Some("tmpfs")).then_some(shm)
    }

    /// A host of 2 GiB with put_away and no keep does not start: the keep
    /// worked out from its memory (all of it the host's own) is nothing, and
    /// the host module would leave every touch waiting for ever. A keep set
    /// under two pages is refused the same way; two pages are taken.
    #[test]
    fn a_worker_whose_keep_is_under_two_pages_does_not_start_and_says_why() {
        let put_away = |keep: Option<u64>| PutAway {
            file: "/var/lib/virtax/away/memory".into(),
            size: virtax_cluster::configuration::Size(8 * GIB),
            keep: keep.map(virtax_cluster::configuration::Size),
        };
        let refused = settle(&put_away(None), 2 * GIB).expect_err("a host of 2 GiB is too small");
        let said = refused.to_string();
        for named in [
            "no keep",
            "2 GiB of memory",
            "too small for put_away",
            "does not start",
        ] {
            assert!(said.contains(named), "it says {named}: {said}");
        }
        for keep in [0, virtax_host_module::PAGE] {
            let refused =
                settle(&put_away(Some(keep)), 16 * GIB).expect_err("a keep under two pages");
            let said = refused.to_string();
            assert!(
                said.contains(&format!(
                    "put_away.keep is {keep} bytes on a host with 16 GiB"
                )),
                "{said}"
            );
            assert!(said.contains("does not start"), "{said}");
        }
        assert_eq!(too_small_said(&put_away(Some(LEAST_KEEP)), 16 * GIB), None);
        assert_eq!(too_small_said(&put_away(None), 4 * GIB), None);
    }

    #[test]
    fn every_start_refuses_a_file_on_a_tmpfs_before_the_module_is_opened_or_told() {
        let Some(shm) = on_tmpfs() else { return };
        let put_away = PutAway {
            file: shm.path().join("away/memory"),
            size: virtax_cluster::configuration::Size(1 << 20),
            keep: Some(virtax_cluster::configuration::Size(64 << 20)),
        };
        let refused = settle(&put_away, 1 << 30).expect_err("refused");
        assert!(
            refused
                .to_string()
                .contains("is on tmpfs, a file system that keeps its files in memory"),
            "{refused:#}"
        );
        assert!(!shm.path().join("away").exists());
    }

    #[test]
    fn a_file_that_is_a_symlink_is_judged_by_where_it_points() {
        let Some(shm) = on_tmpfs() else { return };
        let disk = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).expect("a directory on disk");
        std::fs::write(shm.path().join("there"), b"").expect("a file on tmpfs");
        for target in [shm.path().join("there"), shm.path().join("not-yet/memory")] {
            let link = disk.path().join("memory");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&target, &link).expect("a link");
            assert_eq!(
                in_memory(&link).unwrap(),
                Some("tmpfs"),
                "{}",
                target.display()
            );
            prepared(&link, 1 << 20).expect_err("refused through the link");
        }
        assert!(!shm.path().join("not-yet").exists(), "nothing was made");
        let back = shm.path().join("to-disk");
        std::os::unix::fs::symlink(disk.path().join("memory-on-disk"), &back).expect("a link");
        assert_eq!(in_memory(&back).unwrap(), None);
    }

    #[test]
    fn a_file_on_a_tmpfs_is_refused_before_anything_is_made_and_one_on_a_disk_is_not() {
        let shm = Path::new("/dev/shm");
        if in_memory(&shm.join("x")).ok().flatten() == Some("tmpfs") {
            let file = shm.join(format!(
                "virtax-away-test-{}/not-yet/memory",
                std::process::id()
            ));
            let refused =
                prepared(&file, 1 << 20).expect_err("a put-away file on tmpfs is refused");
            assert!(
                refused
                    .to_string()
                    .contains("is on tmpfs, a file system that keeps its files in memory")
                    && refused
                        .to_string()
                        .contains("it must be on the worker's disk"),
                "{refused}"
            );
            assert!(
                !file.parent().unwrap().exists(),
                "nothing was made before the refusal"
            );
        }
        let relative =
            prepared(Path::new("away/memory"), 1 << 20).expect_err("a relative path is refused");
        assert_eq!(
            relative.to_string(),
            "the file to put memory away in, away/memory, is not an absolute path: it is named from /, never from the worker's working directory"
        );
        let disk = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .expect("a directory on the build's disk");
        assert_eq!(in_memory(&disk.path().join("memory")).unwrap(), None);
    }
}

#[cfg(test)]
mod abi_tests {
    use super::*;

    #[test]
    fn a_worker_puts_memory_away_only_on_a_module_of_abi_2_or_later() {
        let refused = refuse_an_older_module(None).expect_err("no module is refused");
        assert!(
            refused.to_string().contains("no host module is loaded"),
            "{refused}"
        );
        let refused = refuse_an_older_module(Some(1)).expect_err("version 1 is refused");
        let said = refused.to_string();
        assert!(
            said.contains(virtax_host_module::ABI_PARAMETER)
                && said.contains("ABI 1")
                && said.contains("ABI 2"),
            "{said}"
        );
        refuse_an_older_module(Some(2)).expect("version 2");
        refuse_an_older_module(Some(3)).expect("a later version");
    }

    #[test]
    fn a_file_of_its_size_is_kept_only_when_written_and_another_is_made_anew_and_written_once() {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .expect("a directory on the build's disk");
        let file = directory.path().join("away/memory");
        let size = 3 * (1 << 20) + 3 * 4096 + 100;
        assert!(matches!(
            prepared(&file, size).expect("made"),
            Prepared::Made {
                why: Remade::Missing,
                ..
            }
        ));
        let made_once = std::fs::read(&file).expect("read");
        assert_eq!(made_once.len() as u64, size);
        assert!(
            made_once.iter().all(|byte| *byte == 0),
            "written with zeros"
        );

        let mut marked = made_once;
        marked[4096] = 7;
        std::fs::write(&file, &marked).expect("a mark");
        let says = all_written(&file, size);
        match prepared(&file, size).expect("prepared") {
            Prepared::Kept => {
                assert_eq!(says, Some(true));
                assert_eq!(
                    std::fs::read(&file).expect("read")[4096],
                    7,
                    "a written file of its size is kept as it is"
                );
            }
            Prepared::Made { why, .. } => {
                assert_eq!(
                    says, None,
                    "only a file system that does not say has it written again"
                );
                assert_eq!(why, Remade::Unknown);
            }
        }

        made(&file, size).expect("a file whose room is only taken");
        let fallocated = all_written(&file, size);
        let why = match prepared(&file, size).expect("prepared") {
            Prepared::Made { why, .. } => why,
            Prepared::Kept => panic!("a file whose room was only taken is never kept"),
        };
        assert!(
            (fallocated == Some(false) && why == Remade::Unwritten)
                || (fallocated.is_none() && why == Remade::Unknown),
            "{fallocated:?} {why:?}"
        );

        assert!(matches!(
            prepared(&file, size + 4096).expect("made anew"),
            Prepared::Made {
                why: Remade::OtherSize,
                ..
            }
        ));
        let anew = std::fs::read(&file).expect("read");
        assert_eq!(anew.len() as u64, size + 4096);
        assert!(
            anew.iter().all(|byte| *byte == 0),
            "a file of another size is made anew"
        );
    }

    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::symlink_metadata(path)
            .expect("there")
            .permissions()
            .mode()
            & 0o7777
    }

    /// The file to put memory away in that the worker makes is read and
    /// written by its owner alone, and so is a directory the worker makes
    /// for it; a directory that was there is left as it was.
    #[test]
    fn the_put_away_file_the_worker_makes_is_its_owner_s_alone() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .expect("a directory on the build's disk");
        let file = directory.path().join("away/deeper/memory");
        prepared(&file, 1 << 20).expect("made");
        assert_eq!(mode_of(&file), 0o600, "the file");
        assert_eq!(mode_of(&directory.path().join("away/deeper")), 0o700);
        assert_eq!(mode_of(&directory.path().join("away")), 0o700);
        let there = directory.path().join("there");
        std::fs::create_dir(&there).expect("a directory there");
        std::fs::set_permissions(&there, std::fs::Permissions::from_mode(0o755)).expect("0755");
        prepared(&there.join("memory"), 1 << 20).expect("made");
        assert_eq!(mode_of(&there.join("memory")), 0o600);
        assert_eq!(mode_of(&there), 0o755, "a directory that was there is left");
    }

    /// A file of its size, written already, of mode 0644, is kept, and at
    /// the start made its owner's alone, the worker's, before the module is
    /// told of it; once so, nothing more is done or said of it.
    #[test]
    fn a_kept_put_away_file_of_mode_0644_is_made_0600_at_the_start() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .expect("a directory on the build's disk");
        let file = directory.path().join("memory");
        let size = 1 << 20;
        std::fs::write(&file, vec![0; size as usize]).expect("a file written as dd writes it");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("0644");
        if all_written(&file, size) == Some(true) {
            assert!(matches!(
                prepared(&file, size).expect("kept"),
                Prepared::Kept
            ));
        }
        // SAFETY: geteuid takes nothing and cannot fail.
        let worker = unsafe { libc::geteuid() };
        assert_eq!(
            made_private(&file),
            Private::Made {
                mode: 0o644,
                owner: worker
            }
        );
        assert_eq!(mode_of(&file), 0o600);
        assert_eq!(std::fs::metadata(&file).expect("there").uid(), worker);
        assert_eq!(made_private(&file), Private::Already, "nothing said again");
    }

    /// A put-away file named by a link, to a file on another disk as a
    /// host may set it, is used through it: what it names is made 0600 and
    /// the link stays a link.
    #[test]
    fn a_link_to_a_put_away_file_of_mode_0644_is_followed_and_what_it_names_made_0600() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .expect("a directory on the build's disk");
        let target = directory.path().join("on-another-disk");
        let size = 1 << 20;
        std::fs::write(&target, vec![0; size as usize]).expect("a file");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).expect("0644");
        let link = directory.path().join("memory");
        std::os::unix::fs::symlink(&target, &link).expect("a link");
        prepared(&link, size).expect("prepared through the link");
        assert!(matches!(
            made_private(&link),
            Private::Made { mode: 0o644, .. }
        ));
        assert_eq!(mode_of(&target), 0o600);
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("there")
                .file_type()
                .is_symlink(),
            "the link stays a link"
        );
    }

    /// A file whose mode the worker cannot set (one of another owner, here
    /// root's, to a worker that is not root) is said, with the file, its
    /// mode and why, and used as before: the start goes on.
    #[test]
    fn a_put_away_file_whose_mode_cannot_be_set_is_said_and_used_as_before() {
        // SAFETY: geteuid takes nothing and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            println!("run as root, every file's mode can be set: nothing to judge");
            return;
        }
        let file = Path::new("/etc/passwd");
        let before = mode_of(file);
        let Private::Not(said) = made_private(file) else {
            panic!("a file of root's is not made private by another user");
        };
        for words in [
            "the file to put memory away in, /etc/passwd",
            &format!("(mode {before:04o})"),
            "can be read by other users of this host and could not be made private",
            "its mode cannot be set to 0600",
            "it is used as before",
        ] {
            assert!(said.contains(words), "it says {words:?}: {said}");
        }
        assert_eq!(mode_of(file), before);
    }

    /// Prepares `file` of `size` bytes, made anew for `why`: the worker
    /// says that it writes it, and why, before it begins, the file as it
    /// was and locked against an installer that looks from outside; and
    /// once it is written no lock is left on it.
    fn says_why_before_it_writes(file: &Path, size: u64, why: Remade) {
        let before = std::fs::metadata(file).ok().map(|found| found.len());
        let mut said = None;
        match prepared_waiting(
            file,
            size,
            |told| {
                let length = std::fs::metadata(file).ok().map(|found| found.len());
                let free = std::fs::File::open(file).is_ok_and(|opened| {
                    // SAFETY: flock takes an open descriptor, and touches nothing else.
                    unsafe { libc::flock(opened.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) == 0 }
                });
                said = Some((writing_said(told), length, !free));
            },
            |_| {},
        )
        .expect("prepared")
        {
            Prepared::Made { why: made, .. } => assert_eq!(made, why),
            Prepared::Kept => panic!("made anew for {why:?}"),
        }
        let (line, length, locked) = said.expect("the worker says it writes the file");
        for words in [
            "the file to put memory away in is made and written once with zeros before the worker begins",
            &format!("as {};", why.said()),
            "holds a lock on it (flock) while it writes it",
        ] {
            assert!(line.contains(words), "it says {words:?}: {line}");
        }
        assert_eq!(
            length,
            before.or(Some(0)),
            "said before anything of the file is written"
        );
        assert!(locked, "locked when it is said, as seen from outside");
        // A process forked meanwhile by another test holds a copy of the
        // descriptor until its exec closes it: the lock is let go then.
        let opened = std::fs::File::open(file).expect("the file is there");
        let started = std::time::Instant::now();
        // SAFETY: flock takes an open descriptor, and touches nothing else.
        while unsafe { libc::flock(opened.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } != 0 {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "no lock is left once the file is written"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A file another process holds a lock on (an installer looking, a
    /// backup) is waited for, the worker saying so at once and again while
    /// it waits, and written once it is let go.
    #[test]
    fn a_worker_says_it_waits_for_a_lock_another_holds_on_its_put_away_file() {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .expect("a directory on the build's disk");
        let file = directory.path().join("memory");
        std::fs::write(&file, b"short").expect("a file of another size");
        let held = std::fs::File::open(&file).expect("the file opens");
        // SAFETY: flock takes an open descriptor, and touches nothing else.
        assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_SH) }, 0);
        let (told, waits) = std::sync::mpsc::channel();
        let preparing = {
            let file = file.clone();
            std::thread::spawn(move || {
                prepared_waiting(
                    &file,
                    1 << 20,
                    |_| {},
                    |waited| {
                        let _ = told.send(waited);
                    },
                )
            })
        };
        let first = waits
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the worker says at once that it waits for the lock");
        assert!(first < std::time::Duration::from_secs(1), "{first:?}");
        assert_eq!(
            std::fs::metadata(&file).expect("there").len(),
            5,
            "nothing is written while another holds its lock"
        );
        drop(held);
        let prepared = preparing.join().expect("it ends").expect("prepared");
        assert!(matches!(
            prepared,
            Prepared::Made {
                why: Remade::OtherSize,
                ..
            }
        ));
        assert_eq!(std::fs::metadata(&file).expect("there").len(), 1 << 20);
        let said = waiting_said(&file, std::time::Duration::from_secs(31));
        for words in [
            "another process holds a lock on the file to put memory away in",
            &file.display().to_string(),
            "the worker waits for it to let go before it writes the file",
            "31 s",
        ] {
            assert!(said.contains(words), "it says {words:?}: {said}");
        }
    }

    /// A worker says that it writes its file to put memory away in, and
    /// why, before it begins: for a file missing, of another size, and one
    /// whose room was only taken (fallocate), not written yet, or one its
    /// file system does not say of.
    #[test]
    fn a_worker_says_why_it_writes_its_put_away_file_before_it_begins() {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .expect("a directory on the build's disk");
        let file = directory.path().join("away/memory");
        let size: u64 = 2 << 20;
        says_why_before_it_writes(&file, size, Remade::Missing);
        says_why_before_it_writes(&file, size + 4096, Remade::OtherSize);
        made(&file, size).expect("a file whose room is only taken, as by fallocate");
        let why = match all_written(&file, size) {
            Some(false) => Remade::Unwritten,
            None => Remade::Unknown,
            Some(true) => panic!("a file whose room was only taken is not written"),
        };
        says_why_before_it_writes(&file, size, why);
    }

    /// What a worker says before it writes its file names each of the four
    /// reasons it writes it for, the one a file system that does not say
    /// of its extents included, which no test here can make.
    #[test]
    fn what_a_worker_says_before_it_writes_its_put_away_file_names_its_reason() {
        for (why, words) in [
            (Remade::Missing, "as no file was at its path;"),
            (
                Remade::OtherSize,
                "as the file at its path was of another size;",
            ),
            (
                Remade::Unwritten,
                "as the file at its path had extents not written yet;",
            ),
            (
                Remade::Unknown,
                "as the file system does not say whether its extents are written;",
            ),
        ] {
            let said = writing_said(why);
            assert!(said.contains(words), "{why:?}: {said}");
            assert!(said.starts_with("the file to put memory away in is made and written once with zeros before the worker begins"), "{said}");
        }
    }

    /// Punches a hole of `length` bytes at `at` into `file`, its size kept;
    /// false where its file system punches none.
    fn punched(file: &Path, at: u64, length: u64) -> bool {
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .open(file)
            .expect("the file opens");
        // SAFETY: fallocate takes an open descriptor and a range, and touches nothing else.
        let done = unsafe {
            libc::fallocate(
                opened.as_raw_fd(),
                libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                i64::try_from(at).expect("an offset"),
                i64::try_from(length).expect("a length"),
            )
        };
        done == 0
    }

    #[test]
    fn a_file_with_a_hole_at_its_start_or_in_its_middle_is_not_written_and_is_made_again() {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .expect("a directory on the build's disk");
        let file = directory.path().join("away/memory");
        let size: u64 = 4 << 20;
        for (at, place) in [(0, "at its start"), (2 << 20, "in its middle")] {
            prepared(&file, size).expect("made");
            if all_written(&file, size).is_none() {
                println!("the file system says nothing of extents: nothing to judge");
                return;
            }
            assert_eq!(all_written(&file, size), Some(true), "made whole");
            if !punched(&file, at, 256 << 10) {
                println!("the file system punches no holes: nothing to judge");
                return;
            }
            assert_eq!(
                all_written(&file, size),
                Some(false),
                "a file with a hole {place} is not written"
            );
            assert!(
                matches!(
                    prepared(&file, size).expect("prepared"),
                    Prepared::Made {
                        why: Remade::Unwritten,
                        ..
                    }
                ),
                "a file with a hole {place} is made again"
            );
            assert_eq!(all_written(&file, size), Some(true), "and is whole again");
        }
    }

    #[test]
    fn a_file_the_module_holds_is_written_again_only_with_nothing_put_away_and_not_written_through()
    {
        assert!(
            written_again(0, Some(false), true),
            "extents not written yet"
        );
        assert!(written_again(0, Some(true), false), "another size");
        assert!(
            !written_again(0, Some(true), true),
            "written through and of its size"
        );
        assert!(
            !written_again(0, None, true),
            "a file system that does not say"
        );
        assert!(
            !written_again(4096, Some(false), true),
            "never while anything is put away in it"
        );
    }
}
