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

fn varint(bytes: &mut &[u8]) -> Option<u64> {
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

/// The value of the label `key` of the encoded [`Machine`] in `machine`, read
/// where it lies: nothing is copied, and of the rest no more is looked at than
/// where it ends.
#[must_use]
pub fn label_of<'a>(mut machine: &'a [u8], key: &str) -> Option<&'a str> {
    while !machine.is_empty() {
        let (3, label) = Field::first(&mut machine)? else {
            continue;
        };
        // Its key is written first, and a value only when it has letters.
        let mut label = label.bytes()?;
        let (1, named) = Field::first(&mut label)? else {
            continue;
        };
        if named.bytes()? == key.as_bytes() {
            let value = match label.is_empty() {
                true => label,
                false => Field::first(&mut label)?.1.bytes()?,
            };
            return core::str::from_utf8(value).ok();
        }
    }
    None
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
    fn a_label_is_found_where_it_lies() {
        let label = |key: &str, value: &str| Label {
            key: String::from(key),
            value: String::from(value),
        };
        let machine = Machine {
            id: String::from("mch_1"),
            name: String::from("team"),
            labels: vec![
                label("env", "team"),
                label("none", ""),
                label("team", "bl\u{fc}e"),
                label("team-2", "red"),
            ],
            tags: vec![String::from("team")],
            cpus: 2,
            memory: 1 << 30,
            on: Some(String::from("worker-1")),
            ..Machine::default()
        };
        let bytes = machine.encode_to_vec();
        for key in ["env", "none", "team", "team-2", "tea", "", "blue"] {
            assert_eq!(label_of(&bytes, key), machine.label(key), "{key:?}");
        }
        assert_eq!(label_of(&bytes, "none"), Some(""));
        assert_eq!(label_of(&[], "team"), None);
        // Cut short, it has the label whole or not at all.
        for end in 0..bytes.len() {
            let value = label_of(&bytes[..end], "team");
            assert!(value.is_none() || value == Some("bl\u{fc}e"), "{value:?}");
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
