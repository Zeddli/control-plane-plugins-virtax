//! What a plugin may ask of the cluster.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::marker::PhantomData;

use lockstep_types::{
    Disk, Field, Glance, Kind, Label, LabelTotal, Level, Machine, Network, Point, Query, Read, Row,
    Scan, Total, WorkerNode,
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
        let mut page = Listed::default();
        let mut more = true;
        core::iter::from_fn(move || {
            loop {
                while let Some((number, field)) = page.next() {
                    if number == Listed::ONE {
                        return row(field.bytes()?);
                    }
                    // Where this may not be all, it goes on after the last.
                    scan.after = page.last().and_then(row).map(|row| row.key);
                    more = scan.after.is_some();
                }
                if !more {
                    return None;
                }
                more = false;
                page.again(|bytes| self.read_rows(&scan, bytes));
                scan.most = scan.most.saturating_mul(4);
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

/// The row in `bytes`, its value before its key: a module takes back the
/// memory that it handed out last, and a row that is dropped drops its key
/// first. So whoever goes through many rows has room for all of them.
fn row(bytes: &[u8]) -> Option<Row> {
    let (mut key, mut value, mut rest) = (&[][..], &[][..], bytes);
    while !rest.is_empty() {
        match Field::first(&mut rest)? {
            (1, field) => key = field.bytes()?,
            (2, field) => value = field.bytes()?,
            _ => {}
        }
    }
    let value = value.to_vec();
    Some(Row {
        key: key.to_vec(),
        value,
    })
}

/// A page of a list, a [`Page`](lockstep_types::Page) of things or
/// [`Rows`](lockstep_types::Rows), as a cluster wrote it. They are read out of
/// it one at a time, and the next page takes its place.
#[derive(Debug, Default)]
struct Listed {
    page: Vec<u8>,
    /// Up to where it is read.
    at: usize,
    /// Where the last of the list lies in it that was read.
    last: core::ops::Range<usize>,
}

impl Listed {
    /// The number of the field that holds one of the list. They come first,
    /// and after them one that is there when this may not be all.
    const ONE: u64 = 1;

    /// Has `write` write the next page over this one.
    fn again(&mut self, write: impl FnOnce(&mut Vec<u8>)) {
        write(&mut self.page);
        (self.at, self.last) = (0, 0..0);
    }

    /// The next field of the page, and its number: none at the end.
    fn next(&mut self) -> Option<(u64, Field<'_>)> {
        let mut rest = self.page.get(self.at..).filter(|rest| !rest.is_empty())?;
        let (number, field) = Field::first(&mut rest)?;
        self.at = self.page.len() - rest.len();
        if number == Self::ONE {
            self.last = self.at - field.bytes()?.len()..self.at;
        }
        Some((number, field))
    }

    fn last(&self) -> Option<&[u8]> {
        self.page
            .get(self.last.clone())
            .filter(|last| !last.is_empty())
    }
}

/// A name that is part of a row's key, which has room for 256 bytes: the name
/// itself, unless it is longer than `most`. Then it is the beginning of it, and
/// a number made of all of it, which tells it from others that begin alike.
///
/// ```
/// # use lockstep_plugin::shortened;
/// assert_eq!(shortened(String::from("blue"), 240), "blue");
/// assert_eq!(shortened("blue".repeat(9), 30), "blueblueblueb~bc142a844a87fecd");
/// ```
#[must_use]
pub fn shortened(name: String, most: usize) -> String {
    if name.len() <= most {
        return name;
    }
    let number = name
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |number, byte| {
            (number ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let mut end = most.saturating_sub(17);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}~{number:016x}", &name[..end])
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
    page: Listed,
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
            page: Listed::default(),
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

    /// Reads the next page over this one.
    fn turn(&mut self) {
        self.more = false;
        let (kind, query) = (self.kind, &self.query);
        self.page
            .again(|bytes| self.cluster.read_page(kind, query, bytes));
        self.query.most = self.query.most.saturating_mul(4);
    }

    /// Goes on to the next one, and gives it as virtax encoded it.
    fn next_encoded(&mut self) -> Option<&[u8]> {
        loop {
            match self.page.next() {
                Some((Listed::ONE, _)) => break,
                Some((_, field)) => {
                    let last = field.bytes()?.to_vec();
                    self.goes_on_after(last);
                }
                None if self.more => self.turn(),
                None => return None,
            }
        }
        self.page.last()
    }

    /// Notes that this page may not be all, and what the next goes on after.
    fn goes_on_after(&mut self, last: Vec<u8>) {
        self.query.after = String::from_utf8(last).ok();
        self.more = self.query.after.is_some();
    }
}

/// The kinds whose things have an id, a name and labels.
pub trait Labelled: Read {}

impl Labelled for Machine {}
impl Labelled for Disk {}
impl Labelled for Network {}
impl Labelled for Point {}

impl<T: Labelled> Things<'_, T> {
    /// Has `look` look at each of them at a glance, for whoever goes through
    /// all there are and needs little of each. It costs less than reading them
    /// does, and none of the plugin's memory however many they are.
    pub fn glanced(mut self, mut look: impl FnMut(Glance<'_>)) {
        while let Some(thing) = self.next_encoded() {
            look(Glance::at(thing));
        }
    }
}

impl Things<'_, Machine> {
    /// All of them as virtax encoded them, for whoever goes through every
    /// machine of a large cluster and needs little of each: to look at one at
    /// a glance costs a third of what reading it does. They are in memory all
    /// at once, most of them with one or two hundred bytes.
    #[must_use]
    pub fn encoded(mut self) -> Encoded {
        let mut pages = Vec::new();
        while self.more {
            self.turn();
            let mut last = None;
            while let Some((number, field)) = self.page.next() {
                if number != Listed::ONE {
                    last = field.bytes().map(<[u8]>::to_vec);
                }
            }
            if let Some(last) = last {
                self.goes_on_after(last);
            }
            pages.push(core::mem::take(&mut self.page.page));
        }
        Encoded(pages)
    }
}

/// Machines as virtax encoded them, by the pages they came in.
#[derive(Debug, Clone, Default)]
pub struct Encoded(Vec<Vec<u8>>);

impl Encoded {
    /// Each of them, in the order of their ids.
    pub fn glances(&self) -> impl Iterator<Item = Glance<'_>> {
        self.0.iter().flat_map(|page| {
            let mut rest = &page[..];
            core::iter::from_fn(move || match Field::first(&mut rest)? {
                (Listed::ONE, machine) => machine.bytes().map(Glance::at),
                _ => None,
            })
        })
    }
}

impl<T: Read> Iterator for Things<'_, T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        thing(self.next_encoded()?)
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
    use crate::trial::{Trial, running};

    /// Lists are read in pages that end at the 16th, the 80th, the 336th and
    /// so on: each thing and each row is there once, wherever a list ends.
    #[test]
    fn a_list_is_whole_and_in_its_order_however_long_it_is() {
        for many in [0, 1, 15, 16, 17, 79, 80, 81, 336, 1_500] {
            let ids: Vec<String> = (0..many).map(|at| format!("m{at:05}")).collect();
            let mut trial = Trial::new();
            for (at, id) in ids.iter().enumerate() {
                let team = ["blue", "red"][at % 2];
                trial = trial.with(running(id, &[("team", team), ("own", id)]));
            }
            let cluster = trial.cluster();
            for id in &ids {
                cluster.put(format!("row/{id}"), id).expect("it fits");
            }
            cluster.put("another", "").expect("it fits");
            let machines = cluster.machines().map(|machine| machine.id);
            assert_eq!(machines.collect::<Vec<_>>(), ids);
            let encoded = cluster.machines().encoded();
            let own = encoded.glances().map(|machine| machine.label("own"));
            assert!(own.eq(ids.iter().map(|id| Some(id.as_str()))));
            let mut glanced = Vec::new();
            cluster.machines().glanced(|machine| {
                assert_eq!(
                    (machine.id(), machine.name()),
                    (machine.label("own"), machine.id())
                );
                glanced.extend(machine.id().map(String::from));
            });
            assert_eq!(glanced, ids);
            let red = cluster.machines().labelled("team", "red");
            let odd = ids.iter().skip(1).step_by(2);
            assert_eq!(red.map(|machine| machine.id).collect::<Vec<_>>(), {
                odd.cloned().collect::<Vec<_>>()
            });
            let totals = cluster.totals("own").map(|total| {
                assert_eq!(total.machines, 1);
                total.value
            });
            assert_eq!(totals.collect::<Vec<_>>(), ids);
            let rows = cluster.rows("row/").map(|row| {
                assert_eq!(row.key, [&b"row/"[..], &row.value].concat());
                String::from_utf8(row.value).expect("text")
            });
            assert_eq!(rows.collect::<Vec<_>>(), ids);
            assert_eq!(cluster.rows("").count(), many + 1);
        }
    }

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
