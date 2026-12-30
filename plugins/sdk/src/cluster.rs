//! What a plugin may ask of the cluster.

use alloc::string::String;
use alloc::vec::{self, Vec};
use core::fmt;
use core::marker::PhantomData;

use lockstep_types::{
    Disk, Kind, Label, LabelTotal, Level, Machine, Network, Point, Query, Read, Row, Rows, Scan,
    Total, WorkerNode,
};

/// The cluster a hook is asked in. It is asked in the middle of a change, so
/// everything it answers is the same on every node.
#[derive(Debug, Default)]
pub struct Cluster {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) has: core::cell::RefCell<crate::trial::Has>,
}

impl Cluster {
    /// The plugin's own setting `key`, as an operator gave it.
    #[must_use]
    pub fn setting(&self, key: &str) -> Setting {
        Setting(self.read_setting(key))
    }

    /// How many machines have the label `key` with `value` and are wanted
    /// running or paused, with their processors and memory. It costs the same
    /// however many they are. `place` may not ask for it.
    #[must_use]
    pub fn total(&self, key: &str, value: &str) -> Total {
        self.read_total(key, value)
    }

    /// What [`total`](Self::total) says of each value of the label `key` that
    /// such a machine has, in the order of the values. It costs by how many
    /// values there are, and not by the machines. `place` may not ask for it.
    pub fn totals(&self, key: &str) -> impl Iterator<Item = LabelTotal> + '_ {
        Things::of(self, Kind::LabelTotal).labelled(key, "")
    }

    /// The machine `id`.
    #[must_use]
    pub fn machine(&self, id: &str) -> Option<Machine> {
        self.thing(Kind::Machine, id)
    }

    /// The worker called `name`.
    #[must_use]
    pub fn worker(&self, name: &str) -> Option<WorkerNode> {
        self.thing(Kind::Worker, name)
    }

    /// The disk `id`.
    #[must_use]
    pub fn disk(&self, id: &str) -> Option<Disk> {
        self.thing(Kind::Disk, id)
    }

    /// The network `id`.
    #[must_use]
    pub fn network(&self, id: &str) -> Option<Network> {
        self.thing(Kind::Network, id)
    }

    /// The point `id`.
    #[must_use]
    pub fn point(&self, id: &str) -> Option<Point> {
        self.thing(Kind::Point, id)
    }

    fn thing<T: Read>(&self, kind: Kind, id: &str) -> Option<T> {
        thing(&self.read_thing(kind, id)?)
    }

    /// Every machine, in the order of their ids. Each that is looked at costs
    /// fuel, and `place` may not ask for them: where a number will do, ask for
    /// a [`total`](Self::total).
    #[must_use]
    pub fn machines(&self) -> Things<'_, Machine> {
        Things::of(self, Kind::Machine)
    }

    /// Every worker, as [`machines`](Self::machines) gives machines.
    #[must_use]
    pub fn workers(&self) -> Things<'_, WorkerNode> {
        Things::of(self, Kind::Worker)
    }

    /// Every disk, as [`machines`](Self::machines) gives machines.
    #[must_use]
    pub fn disks(&self) -> Things<'_, Disk> {
        Things::of(self, Kind::Disk)
    }

    /// Every network, as [`machines`](Self::machines) gives machines.
    #[must_use]
    pub fn networks(&self) -> Things<'_, Network> {
        Things::of(self, Kind::Network)
    }

    /// Every point, as [`machines`](Self::machines) gives machines.
    #[must_use]
    pub fn points(&self) -> Things<'_, Point> {
        Things::of(self, Kind::Point)
    }

    /// The value of the plugin's own row `key`.
    #[must_use]
    pub fn row(&self, key: impl AsRef<[u8]>) -> Option<Vec<u8>> {
        self.read_row(key.as_ref())
    }

    /// The plugin's own rows whose key starts with `prefix`, in the order of
    /// their keys.
    pub fn rows(&self, prefix: impl AsRef<[u8]>) -> impl Iterator<Item = Row> + '_ {
        let mut scan = Scan {
            prefix: prefix.as_ref().to_vec(),
            most: FIRST,
            ..Scan::default()
        };
        let mut page = Rows {
            more: true,
            ..Rows::default()
        };
        let mut rows = Vec::new().into_iter();
        core::iter::from_fn(move || {
            loop {
                if let Some(row) = rows.next() {
                    return Some(row);
                }
                if !page.more {
                    return None;
                }
                page = self.read_rows(&scan);
                // A page that says there is more has a last row to go on
                // after.
                scan.after = page.rows.last().map(|row| row.key.clone());
                scan.most = scan.most.saturating_mul(4);
                page.more &= scan.after.is_some();
                rows = core::mem::take(&mut page.rows).into_iter();
            }
        })
    }

    /// Makes one of the plugin's own rows, or writes it anew. Neither `place`
    /// nor a query may.
    ///
    /// # Errors
    ///
    /// [`NotKept`] when it was not written.
    pub fn put(&self, key: impl AsRef<[u8]>, value: impl AsRef<[u8]>) -> Result<(), NotKept> {
        match self.write_row(key.as_ref(), value.as_ref()) {
            true => Ok(()),
            false => Err(NotKept),
        }
    }

    /// Deletes one of the plugin's own rows, and says whether there was one.
    /// Neither `place` nor a query may.
    pub fn delete(&self, key: impl AsRef<[u8]>) -> bool {
        self.delete_row(key.as_ref())
    }

    /// Writes a line to the log of every node.
    pub fn log(&self, level: Level, line: &str) {
        self.write_line(level, line);
    }
}

/// The thing in `bytes`, which are what a cluster answered for one.
fn thing<T: Read>(bytes: &[u8]) -> Option<T> {
    // SAFETY: virtax, or the cluster of a trial, wrote the thing as `prost`
    // encodes it, whose texts are strings of Rust.
    unsafe { T::read(bytes) }
}

/// A row was not written: its key is empty or longer than 256 bytes, its
/// value is longer than 64 KiB, or the plugin has as many rows, or as much in
/// them, as one may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotKept;

impl fmt::Display for NotKept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the row is too large, or the plugin has no room for more")
    }
}

/// How much the first page has at most, so that whoever looks at a few pays
/// for little more. Each page after it may have four times as much as the one
/// before.
const FIRST: u32 = 16;

/// The things of one kind, in the order of their ids. They are read a page at
/// a time, as they are asked for.
#[derive(Debug)]
pub struct Things<'a, T> {
    cluster: &'a Cluster,
    kind: Kind,
    query: Query,
    page: vec::IntoIter<Vec<u8>>,
    /// Whether there may be more after this page.
    more: bool,
    of: PhantomData<T>,
}

impl<'a, T> Things<'a, T> {
    fn of(cluster: &'a Cluster, kind: Kind) -> Self {
        Self {
            cluster,
            kind,
            query: Query {
                most: FIRST,
                ..Query::default()
            },
            page: Vec::new().into_iter(),
            more: true,
            of: PhantomData,
        }
    }

    /// Those alone that have the label `key` with `value`. The others are
    /// looked at, and paid for, all the same.
    #[must_use]
    pub fn labelled(mut self, key: &str, value: &str) -> Self {
        self.query.label = Some(Label {
            key: String::from(key),
            value: String::from(value),
        });
        self
    }
}

impl<T: Read> Iterator for Things<'_, T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        loop {
            if let Some(thing) = self.page.next() {
                return self::thing(&thing);
            }
            if !self.more {
                return None;
            }
            let page = self.cluster.read_page(self.kind, &self.query);
            self.more = page.next.is_some();
            self.query.after = page.next;
            self.query.most = self.query.most.saturating_mul(4);
            self.page = page.things.into_iter();
        }
    }
}

/// A setting: what an operator wrote, if anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting(Option<String>);

impl Setting {
    /// The setting that says `text`.
    #[must_use]
    pub fn of(text: &str) -> Self {
        Self(Some(String::from(text)))
    }

    /// It as it was written.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        self.0.as_deref()
    }

    /// It as a whole number: none when it is not set, or is no such number.
    #[must_use]
    pub fn number(&self) -> Option<u64> {
        self.text()?.trim().parse().ok()
    }

    /// It as a percentage, `85` and `85%` alike.
    #[must_use]
    pub fn percent(&self) -> Option<u64> {
        let text = self.text()?.trim();
        text.strip_suffix('%')
            .unwrap_or(text)
            .trim_end()
            .parse()
            .ok()
    }

    /// It as a size in bytes, as `vx` takes one: `64GiB`, `64G`, `512MiB`, or
    /// a number of bytes.
    #[must_use]
    pub fn bytes(&self) -> Option<u64> {
        let text = self.text()?.trim();
        let digits = text
            .find(|letter: char| !letter.is_ascii_digit())
            .unwrap_or(text.len());
        let (amount, unit) = text.split_at(digits);
        let unit = unit.trim_start();
        let power = [
            &["", "b"][..],
            &["k", "kib"],
            &["m", "mib"],
            &["g", "gib"],
            &["t", "tib"],
        ]
        .iter()
        .zip(0..)
        .find(|(names, _)| names.iter().any(|name| unit.eq_ignore_ascii_case(name)))
        .map(|(_, power)| power)?;
        amount.parse::<u64>().ok()?.checked_mul(1024_u64.pow(power))
    }
}

/// A size in bytes, as `vx` writes one: `64 GiB`, or `1.5 GiB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Size(pub u64);

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
        let amount = u128::from(self.0);
        let mut power = 0;
        while power + 1 < UNITS.len() && amount >= 1 << (10 * (power + 1)) {
            power += 1;
        }
        let tenths = |power: usize| {
            let unit = 1_u128 << (10 * power);
            (amount * 10 + unit / 2) >> (10 * power)
        };
        let mut rounded = tenths(power);
        if rounded >= 10_240 && power + 1 < UNITS.len() {
            power += 1;
            rounded = tenths(power);
        }
        // Rounded to a tenth, it fits by far.
        let rounded = u64::try_from(rounded).unwrap_or(u64::MAX);
        match rounded % 10 {
            0 => write!(f, "{} {}", rounded / 10, UNITS[power]),
            tenth => write!(f, "{}.{tenth} {}", rounded / 10, UNITS[power]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_read_as_what_it_is_asked_for() {
        let setting = Setting::of;
        assert_eq!(setting("85").percent(), Some(85));
        assert_eq!(setting(" 85 % ").percent(), Some(85));
        assert_eq!(setting("lots").percent(), None);
        assert_eq!(setting("-5").percent(), None);
        assert_eq!(setting("0.5").percent(), None);
        assert_eq!(setting("85%").number(), None);
        assert_eq!(setting(" 12 ").number(), Some(12));
        assert_eq!(Setting(None).percent(), None);
        assert_eq!(Setting(None).text(), None);
        assert_eq!(Setting(None).bytes(), None);
    }

    #[test]
    fn a_size_is_read_as_vx_reads_one_and_written_as_vx_writes_one() {
        let bytes = |text: &str| Setting::of(text).bytes();
        assert_eq!(bytes("64GiB"), Some(64 << 30));
        assert_eq!(bytes("64g"), Some(64 << 30));
        assert_eq!(bytes(" 64 GiB "), Some(64 << 30), "as it is written, too");
        assert_eq!(bytes("512MiB"), Some(512 << 20));
        assert_eq!(bytes("3t"), Some(3 << 40));
        assert_eq!(bytes("7k"), Some(7 << 10));
        assert_eq!(bytes("100"), Some(100));
        assert_eq!(bytes("100B"), Some(100));
        assert_eq!(bytes("0"), Some(0));
        for wrong in [
            "",
            "lots",
            "GiB",
            "1.5GiB",
            "-1",
            "64GB",
            "64 Gi B",
            "99999999999T",
        ] {
            assert_eq!(bytes(wrong), None, "{wrong:?}");
        }
        let written = |bytes: u64| Size(bytes).to_string();
        assert_eq!(written(64 << 30), "64 GiB");
        assert_eq!(written(3 << 29), "1.5 GiB");
        assert_eq!(written(0), "0 B");
        assert_eq!(written(1023), "1023 B");
        assert_eq!(written((1 << 20) - 1), "1 MiB");
        assert_eq!(written(u64::MAX), "16777216 TiB");
        for size in [0, 1, 1 << 10, 5 << 20, 3 << 29, 7 << 40] {
            let read = Setting::of(&written(size)).bytes();
            assert!(read == Some(size) || size == 3 << 29, "{size}");
        }
    }
}
