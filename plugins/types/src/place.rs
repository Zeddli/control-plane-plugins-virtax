//! The input of the `place` hook: a head of 64 bytes, a record of 64 bytes
//! for every worker that fits, then the workers' names and the machine as
//! the plugin sees it.
//!
//! It is the one input that is no message: a cluster may have thousands of
//! workers, and a plugin compares records of a fixed layout without decoding
//! any of them. Every number is little-endian.
//!
//! | Offset in the head | Type | What |
//! | --- | --- | --- |
//! | 0 | u32 | The version of this layout, [`LAYOUT`] |
//! | 4 | u32 | The number of records |
//! | 8 | u32 | The machine's processors |
//! | 12 | u32 | Why it is placed, [`Why`] |
//! | 16 | u64 | The machine's memory |
//! | 24 | u32 + u32 | Where the machine's view starts, and its length |
//! | 32 | | Zero |
//!
//! | Offset in a record | Type | What |
//! | --- | --- | --- |
//! | 0 | u64 | The worker's memory in total |
//! | 8 | u64 | The memory given to machines there |
//! | 16 | u64 | The machine's shared memory that is there already |
//! | 24 | u64 | The machine's shared memory that would have to be loaded |
//! | 32 | u64 | The memory in use there now |
//! | 40 | u32 | The worker's processors |
//! | 44 | u32 | The machines there |
//! | 48 | u32 | Flags: [`PINNED`], [`PUTS_AWAY`], [`SIZE_UNKNOWN`] |
//! | 52 | u32 + u32 | Where the worker's name starts, and its length |
//! | 60 | u32 | Zero |

use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::read::text;

/// The version of this layout.
pub const LAYOUT: u32 = 1;
/// The length of the head.
pub const HEAD: usize = 64;
/// The length of one worker's record.
pub const RECORD: usize = 64;

/// The worker has all of what of the machine is pinned.
pub const PINNED: u32 = 1;
/// The worker puts memory away, so what its machines were given may be more
/// than it holds.
pub const PUTS_AWAY: u32 = 1 << 1;
/// The worker has not said how much memory it has: its total is zero.
pub const SIZE_UNKNOWN: u32 = 1 << 2;

/// Why a machine is being placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Why {
    /// It is being created.
    Create = 1,
    /// Somebody asked for it to start.
    Start = 2,
    /// It wakes from hibernation.
    Wake = 3,
    /// It moves off the worker it is on.
    Move = 4,
    /// It waited for room, and is looked at again.
    Waited = 5,
}

impl Why {
    /// The reason the head's number stands for.
    #[must_use]
    pub fn of(number: u32) -> Option<Self> {
        Some(match number {
            1 => Self::Create,
            2 => Self::Start,
            3 => Self::Wake,
            4 => Self::Move,
            5 => Self::Waited,
            _ => return None,
        })
    }
}

/// The machine a worker is chosen for.
#[derive(Debug, Clone, Copy)]
pub struct Placing<'a> {
    pub why: Why,
    pub cpus: u32,
    pub memory: u64,
    /// [`Machine`](crate::Machine), encoded.
    pub view: &'a [u8],
}

/// One worker that fits, as the writer takes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Worker<'a> {
    pub name: &'a str,
    pub memory: u64,
    pub given: u64,
    pub shared_here: u64,
    pub shared_to_load: u64,
    pub in_use: u64,
    pub cpus: u32,
    pub machines: u32,
    pub flags: u32,
}

/// The input is longer than a position in it can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLong;

/// The input that asks for a worker for `placing` among `workers`.
///
/// # Errors
///
/// [`TooLong`] when a position in it would not fit in 32 bits.
pub fn write(placing: &Placing<'_>, workers: &[Worker<'_>]) -> Result<Vec<u8>, TooLong> {
    let names: usize = workers.iter().map(|worker| worker.name.len()).sum();
    let records = HEAD + workers.len() * RECORD;
    let whole = records + names + placing.view.len();
    // The last position there is; every other one is below it.
    let _ = number(whole)?;
    let mut input = Vec::with_capacity(whole);
    input.extend_from_slice(&LAYOUT.to_le_bytes());
    input.extend_from_slice(&number(workers.len())?.to_le_bytes());
    input.extend_from_slice(&placing.cpus.to_le_bytes());
    input.extend_from_slice(&(placing.why as u32).to_le_bytes());
    input.extend_from_slice(&placing.memory.to_le_bytes());
    input.extend_from_slice(&number(records + names)?.to_le_bytes());
    input.extend_from_slice(&number(placing.view.len())?.to_le_bytes());
    input.resize(HEAD, 0);
    let mut name = records;
    for worker in workers {
        for long in [
            worker.memory,
            worker.given,
            worker.shared_here,
            worker.shared_to_load,
            worker.in_use,
        ] {
            input.extend_from_slice(&long.to_le_bytes());
        }
        for short in [
            worker.cpus,
            worker.machines,
            worker.flags,
            number(name)?,
            number(worker.name.len())?,
            0,
        ] {
            input.extend_from_slice(&short.to_le_bytes());
        }
        name += worker.name.len();
    }
    for worker in workers {
        input.extend_from_slice(worker.name.as_bytes());
    }
    input.extend_from_slice(placing.view);
    Ok(input)
}

fn number(of: usize) -> Result<u32, TooLong> {
    u32::try_from(of).map_err(|_| TooLong)
}

/// The input, read where it lies: nothing is copied and no record is decoded
/// before it is asked for.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    bytes: &'a [u8],
    head: &'a [u8; HEAD],
    records: &'a [[u8; RECORD]],
}

impl<'a> Input<'a> {
    /// The input in `bytes`: none when it is of another layout, or shorter
    /// than its head says.
    #[must_use]
    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let (head, rest) = bytes.split_first_chunk::<HEAD>()?;
        if short(head, 0) != LAYOUT {
            return None;
        }
        let (records, _) = rest.as_chunks::<RECORD>();
        let records = records.get(..short(head, 4) as usize)?;
        Some(Self {
            bytes,
            head,
            records,
        })
    }

    /// How many workers there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether there is no worker.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The machine's processors.
    #[must_use]
    pub fn cpus(&self) -> u32 {
        short(self.head, 8)
    }

    /// Why it is placed: none for a reason this build does not know.
    #[must_use]
    pub fn why(&self) -> Option<Why> {
        Why::of(short(self.head, 12))
    }

    /// The machine's memory.
    #[must_use]
    pub fn memory(&self) -> u64 {
        long(self.head, 16)
    }

    /// The machine's view, encoded.
    #[must_use]
    pub fn view(&self) -> &'a [u8] {
        part(self.bytes, short(self.head, 24), short(self.head, 28))
    }

    /// The workers, in the order virtax lists them.
    pub fn workers(&self) -> impl ExactSizeIterator<Item = Candidate<'a>> + Clone + use<'a> {
        let bytes = self.bytes;
        self.records
            .iter()
            .enumerate()
            .map(move |(at, record)| Candidate { at, record, bytes })
    }
}

/// One worker that fits, read from its record where it lies.
#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
    at: usize,
    record: &'a [u8; RECORD],
    bytes: &'a [u8],
}

impl<'a> Candidate<'a> {
    /// Its position in the list: what the hook answers to choose it.
    #[must_use]
    pub fn position(&self) -> usize {
        self.at
    }

    /// Its memory in total: zero when it has not said
    /// ([`Self::says_its_size`]).
    #[must_use]
    pub fn memory(&self) -> u64 {
        long(self.record, 0)
    }

    /// The memory given to machines there.
    #[must_use]
    pub fn given(&self) -> u64 {
        long(self.record, 8)
    }

    /// The machine's shared memory that is there already, or on its way: a
    /// worker says that it has a layer only once it has read it, so for a
    /// machine made from a point, what lies under the point counts as there
    /// from the first machine of that point on that was placed there. Else
    /// machines made in a row would be spread out before any worker said so.
    #[must_use]
    pub fn shared_here(&self) -> u64 {
        long(self.record, 16)
    }

    /// The machine's shared memory that would have to be loaded there: the
    /// rest of it.
    #[must_use]
    pub fn shared_to_load(&self) -> u64 {
        long(self.record, 24)
    }

    /// The memory in use there, as it last said.
    #[must_use]
    pub fn in_use(&self) -> u64 {
        long(self.record, 32)
    }

    /// Its processors: zero when it has not said.
    #[must_use]
    pub fn cpus(&self) -> u32 {
        short(self.record, 40)
    }

    /// The machines there.
    #[must_use]
    pub fn machines(&self) -> u32 {
        short(self.record, 44)
    }

    /// [`PINNED`], [`PUTS_AWAY`] and [`SIZE_UNKNOWN`], together.
    #[must_use]
    pub fn flags(&self) -> u32 {
        short(self.record, 48)
    }

    /// Whether it has all of what of the machine is pinned.
    #[must_use]
    pub fn is_pinned_to(&self) -> bool {
        self.flags() & PINNED != 0
    }

    /// Whether it puts memory away.
    #[must_use]
    pub fn puts_away(&self) -> bool {
        self.flags() & PUTS_AWAY != 0
    }

    /// Whether it has said how much memory it has.
    #[must_use]
    pub fn says_its_size(&self) -> bool {
        self.flags() & SIZE_UNKNOWN == 0
    }

    /// Whether it was given more than `percent` percent of its memory. One
    /// that has not said how much it has counts as such.
    #[must_use]
    pub fn is_given_over(&self, percent: u64) -> bool {
        let (given, memory) = (self.given(), self.memory());
        // Up to 256 TiB the products fit in 64 bits, which in a module costs
        // a tenth of what whole ones do.
        let over = match (given | memory) >> 48 | percent >> 16 {
            0 => given * 100 > memory * percent,
            _ => long_products((given, 100), (memory, percent)).is_gt(),
        };
        over || !self.says_its_size()
    }

    /// The order virtax itself puts workers in: the one given the least
    /// memory for its size first, one that has not said its size last. Of
    /// two that are equal, virtax takes the one that is listed first.
    #[must_use]
    pub fn by_given(&self, other: &Self) -> Ordering {
        match (self.says_its_size(), other.says_its_size()) {
            // Workers of one size, as most clusters have, need no product.
            (true, true) if self.memory() == other.memory() => self.given().cmp(&other.given()),
            (true, true) => products(
                (self.given(), other.memory()),
                (other.given(), self.memory()),
            ),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => Ordering::Equal,
        }
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &'a str {
        text(self.name_bytes()).unwrap_or_default()
    }

    /// Its name as the bytes it is. That they are text is not looked at, which
    /// is a third of what a look at a worker's name costs.
    #[must_use]
    pub fn name_bytes(&self) -> &'a [u8] {
        part(self.bytes, short(self.record, 52), short(self.record, 56))
    }
}

/// The bytes at `from`, `length` long: none of them when they are not all
/// there.
fn part(bytes: &[u8], from: u32, length: u32) -> &[u8] {
    let from = from as usize;
    from.checked_add(length as usize)
        .and_then(|to| bytes.get(from..to))
        .unwrap_or_default()
}

/// How the product of one pair compares with that of the other, however long
/// the two are. It is no part of whom it answers, since a module pays for all
/// that stands in a block once it enters it.
#[inline(never)]
fn products(one: (u64, u64), other: (u64, u64)) -> Ordering {
    /// Half the bits of the numbers this does by itself: up to 4 TiB.
    const HALF: u32 = 21;
    // A product of two such is a high part and a low one, and each fits in 64
    // bits: in a module that costs a fifth of a product of 128.
    let parts = |(a, b): (u64, u64)| {
        let low = a * (b & ((1 << HALF) - 1));
        (a * (b >> HALF) + (low >> HALF), low & ((1 << HALF) - 1))
    };
    match (one.0 | one.1 | other.0 | other.1) >> (2 * HALF) {
        0 => parts(one).cmp(&parts(other)),
        _ => long_products(one, other),
    }
}

/// [`products`] of numbers of any size.
#[inline(never)]
fn long_products(one: (u64, u64), other: (u64, u64)) -> Ordering {
    let product = |(a, b): (u64, u64)| u128::from(a) * u128::from(b);
    product(one).cmp(&product(other))
}

/// The number at `at` of a head or a record. The position is known where this
/// is called, so nothing is left of the look whether it is inside: a plugin
/// pays fuel for every instruction of these, at every worker.
#[inline(always)]
fn short(bytes: &[u8; 64], at: usize) -> u32 {
    match bytes[at..].first_chunk::<4>() {
        Some(four) => u32::from_le_bytes(*four),
        None => 0,
    }
}

#[inline(always)]
fn long(bytes: &[u8; 64], at: usize) -> u64 {
    match bytes[at..].first_chunk::<8>() {
        Some(eight) => u64::from_le_bytes(*eight),
        None => 0,
    }
}

const _: () = assert!(HEAD == 64 && RECORD == 64);

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn workers() -> Vec<Worker<'static>> {
        vec![
            Worker {
                name: "w1",
                memory: 64 << 30,
                given: 3 << 30,
                shared_here: 5,
                shared_to_load: 6,
                in_use: 7,
                cpus: 8,
                machines: 9,
                flags: PINNED | PUTS_AWAY,
            },
            Worker {
                name: "a-longer-name",
                flags: SIZE_UNKNOWN,
                ..Worker::default()
            },
        ]
    }

    fn placing(view: &[u8]) -> Placing<'_> {
        Placing {
            why: Why::Wake,
            cpus: 2,
            memory: 1 << 31,
            view,
        }
    }

    #[test]
    fn what_is_written_is_read() {
        let input = write(&placing(b"view"), &workers()).expect("short enough");
        assert_eq!(input.len(), HEAD + 2 * RECORD + "w1a-longer-nameview".len());
        let read = Input::read(&input).expect("this layout");
        assert_eq!((read.len(), read.is_empty()), (2, false));
        assert_eq!((read.cpus(), read.memory()), (2, 1 << 31));
        assert_eq!(read.why(), Some(Why::Wake));
        assert_eq!(read.view(), b"view");
        let back: Vec<Worker<'_>> = read
            .workers()
            .map(|worker| Worker {
                name: worker.name(),
                memory: worker.memory(),
                given: worker.given(),
                shared_here: worker.shared_here(),
                shared_to_load: worker.shared_to_load(),
                in_use: worker.in_use(),
                cpus: worker.cpus(),
                machines: worker.machines(),
                flags: worker.flags(),
            })
            .collect();
        assert_eq!(back, workers());
        let positions: Vec<usize> = read.workers().map(|worker| worker.position()).collect();
        assert_eq!(positions, [0, 1]);
    }

    /// The offsets of the design's table, held against the bytes: another
    /// layout is another version, never a change of this one.
    #[test]
    fn a_record_is_laid_out_as_the_design_says() {
        let input = write(&placing(b""), &workers()).expect("short enough");
        let record = input[HEAD..].first_chunk::<RECORD>().expect("a record");
        assert_eq!(long(record, 0), 64 << 30);
        assert_eq!(long(record, 8), 3 << 30);
        assert_eq!((long(record, 16), long(record, 24)), (5, 6));
        assert_eq!(long(record, 32), 7);
        assert_eq!((short(record, 40), short(record, 44)), (8, 9));
        assert_eq!(short(record, 48), PINNED | PUTS_AWAY);
        assert_eq!(short(record, 52) as usize, HEAD + 2 * RECORD);
        assert_eq!((short(record, 56), short(record, 60)), (2, 0));
        assert!(input[32..HEAD].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn workers_are_ordered_by_what_they_were_given_for_their_size() {
        let worker = |given, memory| Worker {
            given,
            memory,
            flags: if memory == 0 { SIZE_UNKNOWN } else { 0 },
            ..Worker::default()
        };
        // Half of a large one, a quarter of a small one, a large one past any
        // 64 bits when multiplied, and two that have not said their size.
        let of = [
            worker(32 << 30, 64 << 30),
            worker(2 << 30, 8 << 30),
            worker(u64::MAX, u64::MAX),
            worker(0, 0),
            worker(5, 0),
        ];
        let input = write(&placing(b""), &of).expect("short enough");
        let read: Vec<Candidate<'_>> = Input::read(&input)
            .expect("this layout")
            .workers()
            .collect();
        assert_eq!(read[1].by_given(&read[0]), Ordering::Less);
        assert_eq!(read[0].by_given(&read[2]), Ordering::Less);
        assert_eq!(read[2].by_given(&read[3]), Ordering::Less);
        assert_eq!(read[3].by_given(&read[2]), Ordering::Greater);
        assert_eq!(read[3].by_given(&read[4]), Ordering::Equal);
    }

    #[test]
    fn products_compare_as_their_whole_values_do() {
        let numbers = [
            0,
            1,
            2,
            99,
            100,
            (1 << 21) - 1,
            1 << 21,
            (1 << 21) + 1,
            (3 << 30) + 17,
            64 << 30,
            (64 << 30) + 1,
            (1 << 42) - (1 << 21),
            (1 << 42) - 1,
            1 << 42,
            (1 << 42) + 1,
            u64::MAX - 1,
            u64::MAX,
        ];
        for a in numbers {
            for b in numbers {
                for c in numbers {
                    for d in numbers {
                        assert_eq!(
                            products((a, b), (c, d)),
                            long_products((a, b), (c, d)),
                            "{a} * {b} and {c} * {d}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_worker_is_over_a_percentage_only_past_it() {
        let over = |given, memory, flags, percent| {
            let of = [Worker {
                given,
                memory,
                flags,
                ..Worker::default()
            }];
            let input = write(&placing(b""), &of).expect("short enough");
            let read = Input::read(&input).expect("this layout");
            read.workers().all(|worker| worker.is_given_over(percent))
        };
        assert!(!over(85, 100, 0, 85));
        assert!(over(86, 100, 0, 85));
        assert!(!over(0, 100, 0, 0));
        assert!(over(1, 100, 0, 0));
        assert!(
            !over(199, 100, 0, 200),
            "a worker may be given more than it has"
        );
        assert!(over(u64::MAX, 99, 0, u64::MAX));
        assert!(!over(u64::MAX, 100, 0, u64::MAX));
        assert!(over(u64::MAX, u64::MAX, 0, 99));
        assert!(!over(u64::MAX, u64::MAX, 0, 100));
        assert!(over((1 << 48) - 1, 1, 0, (1 << 16) - 1));
        assert!(!over(1, (1 << 48) - 1, 0, (1 << 16) - 1));
        assert!(
            over(0, 0, SIZE_UNKNOWN, 85),
            "it has not said how much it has"
        );
    }

    #[test]
    fn what_is_no_input_is_not_read() {
        let input = write(&placing(b"view"), &workers()).expect("short enough");
        assert!(Input::read(&[]).is_none());
        assert!(Input::read(&input[..HEAD - 1]).is_none(), "no whole head");
        assert!(
            Input::read(&input[..HEAD + RECORD]).is_none(),
            "a record short"
        );
        let mut other = input.clone();
        other[0] = 2;
        assert!(Input::read(&other).is_none(), "another layout");
        // A head that points past the end gives nothing, and no panic.
        let mut past = input;
        past[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Input::read(&past).expect("this layout").view(), b"");
    }
}
