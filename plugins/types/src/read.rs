//! Reads the messages virtax hands a plugin, in the plugin.
//!
//! They are protobuf, and `prost` could read them too. But a plugin pays for
//! every instruction, and what `prost` generates to read any protobuf at all
//! takes five times as many for messages as small as these. This reads what
//! virtax writes and nothing else: it takes virtax's word that text is text,
//! and skips the fields it does not know, which a later virtax may add.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{
    Admit, Call, Caller, Disk, DiskAltered, Events, Init, Label, LabelTotal, Machine,
    MachineAltered, Network, Page, Point, PointAltered, Row, Rows, Total, Value, WorkerAltered,
    WorkerNode,
};

/// A message a plugin reads.
pub trait Read: Default {
    /// Takes the field of this number: none when it is not of the kind that
    /// the message has under it.
    fn take(&mut self, number: u64, field: Field<'_>) -> Option<()>;

    /// The message in `bytes`: none when they hold no such message.
    ///
    /// # Safety
    ///
    /// `bytes` are a message as its encoder wrote it, or something that is
    /// not read as one: whatever they hold as text must be UTF-8.
    #[must_use]
    unsafe fn read(bytes: &[u8]) -> Option<Self> {
        let mut read = Self::default();
        // SAFETY: the caller's promise.
        unsafe { read.fill(bytes)? };
        Some(read)
    }

    /// Reads into a message that is already where it is to stay: moving one
    /// costs as much as reading a field or two.
    ///
    /// # Safety
    ///
    /// As for [`read`](Self::read).
    unsafe fn fill(&mut self, mut bytes: &[u8]) -> Option<()> {
        while !bytes.is_empty() {
            let (number, field) = Field::first(&mut bytes)?;
            self.take(number, field)?;
        }
        Some(())
    }
}

/// What a field of a message holds that virtax wrote.
#[derive(Debug, Clone, Copy)]
pub struct Field<'a>(Kind<'a>);

#[derive(Debug, Clone, Copy)]
enum Kind<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

/// A number, which mostly has one byte: that of a longer one costs a plugin
/// several times as much.
#[inline(always)]
fn varint(bytes: &mut &[u8]) -> Option<u64> {
    match bytes.split_first()? {
        (byte, rest) if *byte < 0x80 => {
            *bytes = rest;
            Some(u64::from(*byte))
        }
        _ => long_varint(bytes),
    }
}

#[inline(never)]
fn long_varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for at in 0..10 {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << (7 * at);
        if *byte < 0x80 {
            return Some(value);
        }
    }
    None
}

/// Something a field is read into.
trait Holds {
    fn hold(&mut self, field: Field<'_>) -> Option<()>;
}

impl<'a> Field<'a> {
    /// Takes the first field off the message in `bytes`, with its number: none
    /// when they begin with nothing that virtax writes.
    #[inline(always)]
    pub fn first(bytes: &mut &'a [u8]) -> Option<(u64, Self)> {
        let key = varint(bytes)?;
        let field = match key & 7 {
            0 => Kind::Number(varint(bytes)?),
            2 => {
                let length = usize::try_from(varint(bytes)?).ok()?;
                let (field, rest) = bytes.split_at_checked(length)?;
                *bytes = rest;
                Kind::Bytes(field)
            }
            // virtax writes no field of another kind.
            _ => return None,
        };
        Some((key >> 3, Self(field)))
    }

    /// What a field holds that is a text, bytes or a message.
    #[must_use]
    pub fn bytes(self) -> Option<&'a [u8]> {
        match self.0 {
            Kind::Bytes(bytes) => Some(bytes),
            Kind::Number(_) => None,
        }
    }

    fn number(self) -> Option<u64> {
        match self.0 {
            Kind::Number(number) => Some(number),
            Kind::Bytes(_) => None,
        }
    }

    /// The field as the text it is by its message.
    fn text(self) -> Option<String> {
        let text = self.bytes()?.to_vec();
        // SAFETY: a field is only made in `Read::fill`, whose caller promises
        // that what its message has as text is UTF-8. Checking it again costs
        // two hundred units of fuel for each letter that is not ASCII.
        Some(unsafe { String::from_utf8_unchecked(text) })
    }
}

/// `$held` from a field, by an expression that is none when it is of another
/// kind.
macro_rules! holds {
    ($($held:ty: $field:ident => $read:expr;)*) => {
        $(impl Holds for $held {
            fn hold(&mut self, $field: Field<'_>) -> Option<()> {
                *self = $read;
                Some(())
            }
        })*
    };
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a number travels in 64 bits, whatever it has, and is cut to them again"
)]
mod numbers {
    use super::{Field, Holds, String, Vec};

    holds! {
        u32: field => field.number()? as u32;
        u64: field => field.number()?;
        i32: field => (field.number()? as u32).cast_signed();
        bool: field => field.number()? != 0;
        String: field => field.text()?;
        Option<u64>: field => Some(field.number()?);
        Option<String>: field => Some(field.text()?);
        Vec<u8>: field => field.bytes()?.to_vec();
    }
}

impl Holds for Vec<String> {
    fn hold(&mut self, field: Field<'_>) -> Option<()> {
        self.push(field.text()?);
        Some(())
    }
}

impl Holds for Vec<Vec<u8>> {
    fn hold(&mut self, field: Field<'_>) -> Option<()> {
        self.push(field.bytes()?.to_vec());
        Some(())
    }
}

impl<T: Read> Holds for Vec<T> {
    fn hold(&mut self, field: Field<'_>) -> Option<()> {
        self.push(T::default());
        // SAFETY: a message in one that virtax wrote is such a message too.
        unsafe { self.last_mut()?.fill(field.bytes()?) }
    }
}

impl<T: Read> Holds for Option<T> {
    fn hold(&mut self, field: Field<'_>) -> Option<()> {
        // SAFETY: a message in one that virtax wrote is such a message too.
        unsafe { self.get_or_insert_default().fill(field.bytes()?) }
    }
}

/// The fields of each message by their numbers, which are those in its
/// `prost` tags: a test holds the two against each other.
macro_rules! reads {
    ($($message:ident { $($number:literal $field:ident),* })*) => {
        $(impl Read for $message {
            fn take(&mut self, number: u64, field: Field<'_>) -> Option<()> {
                match number {
                    $($number => self.$field.hold(field),)*
                    _ => Some(()),
                }
            }
        })*
    };
}

reads! {
    Label { 1 key, 2 value }
    Machine {
        1 id, 2 name, 3 labels, 4 tags, 5 cpus, 6 memory, 7 from, 8 on, 9 phase, 10 wanted,
        11 moving_to
    }
    WorkerNode { 1 name, 2 cpus, 3 memory, 4 given, 5 in_use, 6 machines, 7 takes_machines }
    Disk { 1 id, 2 name, 3 labels, 4 tags, 5 size, 6 ready, 7 frozen }
    Network { 1 id, 2 name, 3 labels, 4 tags, 5 range }
    Point { 1 id, 2 name, 3 labels, 4 tags, 5 of, 6 cpus, 7 memory, 8 ready }
    MachineAltered { 1 before, 2 after }
    DiskAltered { 1 before, 2 after }
    PointAltered { 1 before, 2 after }
    WorkerAltered { 1 before, 2 after }
    Caller { 1 person, 2 key }
    Admit { 1 action, 2 machines, 3 disks, 4 points, 5 left_out, 6 at, 7 caller }
    Init { 1 step, 2 from, 3 settings, 4 at, 5 caller, 6 off_since, 7 missed_since }
    Events { 1 at, 2 caller, 3 action, 4 part, 5 machines, 6 disks, 7 points, 8 workers }
    Value { 1 name, 2 value }
    Call { 1 name, 2 args, 3 at, 4 caller }
    Total { 1 machines, 2 cpus, 3 memory }
    LabelTotal { 1 value, 2 machines, 3 cpus, 4 memory }
    Page { 1 things, 2 next }
    Row { 1 key, 2 value }
    Rows { 1 rows, 2 more }
}

/// A [`Machine`] at a glance: as virtax encoded it, and read where it lies.
/// Each look goes through it as far as what is looked for and copies nothing,
/// which costs a small part of what reading the whole machine does. A disk, a
/// network and a point have their id, name and labels where a machine has them.
#[derive(Debug, Clone, Copy)]
pub struct Glance<'a>(&'a [u8]);

impl<'a> Glance<'a> {
    /// At the machine that is encoded in `machine`.
    #[must_use]
    pub const fn at(machine: &'a [u8]) -> Self {
        Self(machine)
    }

    #[must_use]
    pub fn id(self) -> Option<&'a str> {
        self.text(1)
    }

    /// Its name, when it has one.
    #[must_use]
    pub fn name(self) -> Option<&'a str> {
        self.text(2)
    }

    /// The value of its label `key`.
    #[must_use]
    pub fn label(self, key: &str) -> Option<&'a str> {
        // How the length of the key is written, or the first byte of that.
        let long = match key.len() {
            long @ ..0x80 => long,
            long => long & 0x7f | 0x80,
        };
        let mut rest = self.0;
        loop {
            let label = found(&mut rest, 3)?;
            // Its key is written first, and a value only when it has letters.
            if label.get(1).is_none_or(|first| usize::from(*first) != long) {
                continue;
            }
            let mut value = label;
            if found(&mut value, 1)? == key.as_bytes() {
                let value = match value {
                    [] => value,
                    _ => found(&mut value, 2)?,
                };
                return text(value);
            }
        }
    }

    /// The worker it is on, when it is on one.
    #[must_use]
    pub fn on(self) -> Option<&'a str> {
        self.text(8)
    }

    /// The worker it is moving to, when it is.
    #[must_use]
    pub fn moving_to(self) -> Option<&'a str> {
        self.text(11)
    }

    /// The worker it is on or, while it moves, the one it is moving to.
    #[must_use]
    pub fn worker(self) -> Option<&'a str> {
        let mut rest = self.0;
        let on = found(&mut rest, 8);
        text(found(&mut rest, 11).or(on)?)
    }

    /// The text its field of this number holds.
    fn text(self, wanted: u8) -> Option<&'a str> {
        let mut rest = self.0;
        text(found(&mut rest, wanted)?)
    }
}

/// The text in `bytes`. Most names are ASCII, and that they are is seen eight
/// letters at a time: Rust's own check costs a module fifty units of fuel for
/// each letter of a short one.
#[inline(never)]
pub(crate) fn text(bytes: &[u8]) -> Option<&str> {
    let (eights, rest) = bytes.as_chunks();
    let eights = eights.iter().map(|eight| u64::from_le_bytes(*eight));
    let ones = rest.iter().map(|one| u64::from(*one));
    match eights.chain(ones).fold(0, |all, part| all | part) & 0x8080_8080_8080_8080 {
        // SAFETY: a byte below 0x80 is a letter by itself, wherever it stands.
        0 => Some(unsafe { core::str::from_utf8_unchecked(bytes) }),
        _ => core::str::from_utf8(bytes).ok(),
    }
}

/// Goes through the message in `rest` up to the next field of the number
/// `wanted`, below 16, that holds text or a message, and gives what it holds:
/// none when there is no such field before the end.
///
/// A loop pays at every turn for all that stands in it, so in this one is only
/// what most fields need.
fn found<'a>(rest: &mut &'a [u8], wanted: u8) -> Option<&'a [u8]> {
    let (bytes, wanted) = (*rest, u16::from(wanted << 3 | 2));
    let mut at = 0;
    let (from, to) = loop {
        // A number below 16 has one byte, and so has a length below 128: then
        // both are looked at as one.
        let two = u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?);
        let from = at + 2;
        let (from, to) = match two & 0x8087 {
            2 => (from, from + usize::from(two >> 8)),
            0 => (from, from),
            _ => long_field(bytes, at)?,
        };
        if two & 0xff == wanted {
            break (from, to);
        }
        at = to;
    };
    let field = bytes.get(from..to)?;
    *rest = bytes.get(to..)?;
    Some(field)
}

/// Where what the field at `at` holds begins and ends.
#[inline(never)]
fn long_field(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let mut rest = bytes.get(at..)?;
    let (_, field) = Field::first(&mut rest)?;
    let to = bytes.len() - rest.len();
    Some((to - field.bytes().map_or(0, <[u8]>::len), to))
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::vec;
    use core::fmt::Debug;

    use prost::Message;

    use super::*;

    fn read<T: Read>(bytes: &[u8]) -> Option<T> {
        // SAFETY: every message here is one that `prost` wrote, with its end
        // cut off or bytes added where no text is.
        unsafe { T::read(bytes) }
    }

    #[test]
    fn a_glance_finds_what_a_machine_has_where_it_lies() {
        let label = |key: &str, value: &str| Label {
            key: String::from(key),
            value: String::from(value),
        };
        let machine = Machine {
            id: String::from("mch_1"),
            name: String::from("team"),
            labels: vec![
                label(&"\u{10348}".repeat(63), "long"),
                label("env", "team"),
                label("none", ""),
                label("team", "bl\u{fc}e"),
                label("team-2", "red"),
            ],
            tags: vec![String::from("team")],
            cpus: 2,
            memory: 1 << 30,
            on: Some(String::from("worker-1")),
            moving_to: Some(String::from("worker-2")),
            ..Machine::default()
        };
        let bytes = machine.encode_to_vec();
        let glance = Glance::at(&bytes);
        let long = "\u{10348}".repeat(63);
        for key in ["env", "none", "team", "team-2", "tea", "", "blue", &long] {
            assert_eq!(glance.label(key), machine.label(key), "{key:?}");
        }
        assert_eq!(glance.label(&long), Some("long"));
        assert_eq!(glance.label("none"), Some(""));
        assert_eq!((glance.id(), glance.name()), (Some("mch_1"), Some("team")));
        assert_eq!(Glance::at(&[]).name(), None);
        assert_eq!(glance.on(), Some("worker-1"));
        assert_eq!(glance.moving_to(), Some("worker-2"));
        for machine in [
            Machine::default(),
            Machine {
                moving_to: None,
                ..machine.clone()
            },
            Machine {
                on: None,
                ..machine.clone()
            },
            machine,
        ] {
            // A later version of virtax may tell more of a machine, under
            // numbers and with lengths of more than one byte.
            let long = "l".repeat(200);
            let more = [&[0x80, 1, 0x82, 2, 0x8a, 1, 200, 1], long.as_bytes()].concat();
            let own = machine.encode_to_vec();
            for bytes in [[&own[..], &more].concat(), [&more[..], &own].concat()] {
                let glance = Glance::at(&bytes);
                assert_eq!(glance.on(), machine.on.as_deref());
                assert_eq!(glance.moving_to(), machine.moving_to.as_deref());
                assert_eq!(glance.worker(), machine.worker());
                assert_eq!(glance.label("team"), machine.label("team"));
            }
        }
        // Cut short, it has each whole or not at all.
        for end in 0..bytes.len() {
            let glance = Glance::at(&bytes[..end]);
            for (found, whole) in [
                (glance.label("team"), "bl\u{fc}e"),
                (glance.on(), "worker-1"),
                (glance.moving_to(), "worker-2"),
            ] {
                assert!(found.is_none_or(|found| found == whole), "{found:?}");
            }
        }
    }

    /// Reads `message` with every field set, as `prost` writes it.
    fn is_read<T: Read + Message + Default + PartialEq + Debug>(message: T) {
        let bytes = message.encode_to_vec();
        // A message with a field that is not set is no test of that field.
        assert!(!format!("{message:?}").contains("None"), "{message:?}");
        assert_eq!(read(&bytes), Some(message));
        assert_eq!(read(&[]), Some(T::default()));
        // What a plugin does not know yet is skipped, a number and bytes.
        let later = [&bytes[..], &[0xf8, 0x01, 0x96, 0x01, 0xfa, 0x01, 2, 7, 7]].concat();
        assert_eq!(read::<T>(&later), read(&bytes));
        // Cut short it holds something else or nothing, as `prost` finds too:
        // a field is there whole or not at all.
        for end in 0..bytes.len() {
            assert_eq!(read(&bytes[..end]), T::decode(&bytes[..end]).ok());
        }
    }

    fn labels() -> Vec<Label> {
        [("env", "production"), ("team", "blue é")]
            .map(|(key, value)| Label {
                key: String::from(key),
                value: String::from(value),
            })
            .to_vec()
    }

    fn text(words: &str) -> String {
        String::from(words)
    }

    fn machine(cpus: u32) -> Machine {
        Machine {
            id: text("mch_1"),
            name: text("one"),
            labels: labels(),
            tags: vec![text("a"), text(""), text("b")],
            cpus,
            memory: u64::MAX,
            from: Some(text("pnt_1")),
            on: Some(text("")),
            phase: 3,
            wanted: -1,
            moving_to: Some(text("w2")),
        }
    }

    #[test]
    fn every_message_is_read_as_prost_reads_it() {
        is_read(labels()[1].clone());
        is_read(machine(300));
        let worker = WorkerNode {
            name: text("w1"),
            cpus: u32::MAX,
            memory: 1 << 35,
            given: 1 << 14,
            in_use: 127,
            machines: 128,
            takes_machines: true,
        };
        is_read(worker.clone());
        let disk = Disk {
            id: text("dsk_1"),
            name: text("data"),
            labels: labels(),
            tags: vec![text("x")],
            size: 5 << 30,
            ready: true,
            frozen: true,
        };
        is_read(disk.clone());
        is_read(Network {
            id: text("net_1"),
            name: text("inner"),
            labels: labels(),
            tags: vec![text("x")],
            range: Some(text("10.0.0.0/24")),
        });
        let point = Point {
            id: text("pnt_1"),
            name: text("warm"),
            labels: labels(),
            tags: vec![text("x")],
            of: text("mch_1"),
            cpus: 4,
            memory: 4 << 30,
            ready: true,
        };
        is_read(point.clone());
        let caller = Some(Caller {
            person: text("psn_1"),
            key: text("key_1"),
        });
        let machines = vec![
            MachineAltered {
                before: Some(machine(1)),
                after: Some(machine(2)),
            };
            3
        ];
        let disks = vec![DiskAltered {
            before: Some(disk.clone()),
            after: Some(disk),
        }];
        let points = vec![PointAltered {
            before: Some(point.clone()),
            after: Some(point),
        }];
        is_read(Admit {
            action: 13,
            machines: machines.clone(),
            disks: disks.clone(),
            points: points.clone(),
            left_out: 9,
            at: 1_767_225_600_000,
            caller: caller.clone(),
        });
        is_read(Events {
            at: 1_767_225_600_000,
            caller: caller.clone(),
            action: 4,
            part: 3,
            machines,
            disks,
            points,
            workers: vec![WorkerAltered {
                before: Some(worker.clone()),
                after: Some(worker),
            }],
        });
        is_read(Init {
            step: 2,
            from: Some(text("0.1.0")),
            settings: labels(),
            at: u64::MAX,
            caller: caller.clone(),
            off_since: Some(0),
            missed_since: Some(1_767_225_600_000),
        });
        is_read(Call {
            name: text("usage"),
            args: vec![
                Value {
                    name: text("team"),
                    value: text("blue é"),
                };
                2
            ],
            at: 1,
            caller,
        });
        is_read(LabelTotal {
            value: text("blue"),
            machines: 1,
            cpus: 300,
            memory: 1 << 50,
        });
        is_read(Total {
            machines: 1,
            cpus: 2,
            memory: 3 << 40,
        });
        is_read(Page {
            things: vec![vec![1, 2, 3], vec![], vec![0; 200]],
            next: Some(text("mch_9")),
        });
        is_read(Rows {
            rows: vec![
                Row {
                    key: vec![0, 255],
                    value: vec![7; 300]
                };
                4
            ],
            more: true,
        });
    }

    /// A machine that is made has none before, and one that is removed none
    /// after.
    #[test]
    fn what_is_missing_stays_missing() {
        for altered in [
            (Some(machine(1)), None),
            (None, Some(machine(1))),
            (None, Some(Machine::default())),
            (None, None),
        ] {
            let altered = MachineAltered {
                before: altered.0,
                after: altered.1,
            };
            assert_eq!(read(&altered.encode_to_vec()), Some(altered));
        }
    }

    #[test]
    fn what_is_no_message_is_not_read() {
        for (bytes, why) in [
            (&[0x0a][..], "no length"),
            (&[0x0a, 3, b'a'], "shorter than it says"),
            (&[0x08, 1], "a number where text belongs"),
            (&[0x2a, 0], "text where a number belongs"),
            (&[0x28], "no number"),
            (&[0x0d, 0, 0, 0, 0], "a kind virtax does not write"),
            (
                &[0x28, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 1],
                "a number without end",
            ),
        ] {
            assert_eq!(read::<Machine>(bytes), None, "{why}");
        }
    }
}
