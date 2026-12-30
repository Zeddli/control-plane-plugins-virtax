//! A plugin's own rows while it is asked: those the state has, and over them
//! what this call wrote. The state is written only once the call has ended
//! well, so a plugin that is stopped halfway leaves nothing half done.

use std::collections::BTreeMap;
use std::ops::Bound;

use lockstep_types::{Row, Rows, Scan};
use prost::Message;

use crate::call::Cluster;
use crate::limits;

/// What the rows of a plugin take up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    pub rows: u32,
    /// The bytes of their keys and values together.
    pub bytes: u64,
}

/// What a call wrote to the plugin's own rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wrote {
    /// By its key, the value of each row it wrote: none for one it deleted.
    pub rows: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    /// What the plugin's rows take up with that.
    pub held: Held,
}

/// The rows as the plugin that is being asked sees them.
pub(crate) struct Own<'a> {
    cluster: &'a dyn Cluster,
    wrote: Wrote,
}

impl<'a> Own<'a> {
    pub(crate) fn of(cluster: &'a dyn Cluster) -> Self {
        let wrote = Wrote {
            rows: BTreeMap::new(),
            held: cluster.held(),
        };
        Self::after(cluster, wrote)
    }

    /// The rows as a call finds them that goes on where another left off,
    /// which `wrote` them.
    pub(crate) fn after(cluster: &'a dyn Cluster, wrote: Wrote) -> Self {
        Self { cluster, wrote }
    }

    /// What was written, once the call has ended well.
    pub(crate) fn wrote(self) -> Wrote {
        self.wrote
    }

    pub(crate) fn get(&self, key: &[u8]) -> Option<&[u8]> {
        match self.wrote.rows.get(key) {
            Some(written) => written.as_deref(),
            None => self.cluster.row(key),
        }
    }

    /// Writes a row, unless it or all of them together would be too large.
    pub(crate) fn put(&mut self, key: &[u8], value: &[u8]) -> bool {
        if key.is_empty() || key.len() > limits::ROW_KEY || value.len() > limits::ROW_VALUE {
            return false;
        }
        let mut held = self.without(key);
        held.rows = held.rows.saturating_add(1);
        held.bytes = held.bytes.saturating_add(taken_up(key, value));
        if held.rows > limits::ROWS || held.bytes > limits::ROW_BYTES {
            return false;
        }
        self.wrote.held = held;
        self.wrote.rows.insert(key.to_vec(), Some(value.to_vec()));
        true
    }

    /// Deletes a row, and says whether there was one.
    pub(crate) fn delete(&mut self, key: &[u8]) -> bool {
        if self.get(key).is_none() {
            return false;
        }
        self.wrote.held = self.without(key);
        self.wrote.rows.insert(key.to_vec(), None);
        true
    }

    /// What the rows take up but for the one of `key`.
    fn without(&self, key: &[u8]) -> Held {
        let held = self.wrote.held;
        match self.get(key) {
            Some(value) => Held {
                rows: held.rows.saturating_sub(1),
                bytes: held.bytes.saturating_sub(taken_up(key, value)),
            },
            None => held,
        }
    }

    /// The page of rows `scan` asks for. `look` is called before each row
    /// that is looked at.
    pub(crate) fn scan<E>(
        &self,
        scan: &Scan,
        mut look: impl FnMut() -> Result<(), E>,
    ) -> Result<Rows, E> {
        let from = match &scan.after {
            // Rows of the prefix come after all that sort before it.
            Some(after) if after.as_slice() >= scan.prefix.as_slice() => {
                Bound::Excluded(after.as_slice())
            }
            _ => Bound::Included(scan.prefix.as_slice()),
        };
        let mut kept = self.cluster.rows(from).peekable();
        let mut wrote = self
            .wrote
            .rows
            .range::<[u8], _>((from, Bound::Unbounded))
            .peekable();
        let most = match scan.most {
            0 => usize::MAX,
            most => usize::try_from(most).unwrap_or(usize::MAX),
        };
        let mut page = Rows::default();
        let mut length = 0;
        loop {
            // Of two rows of one key the one that was written counts.
            let (key, value) = match (kept.peek(), wrote.peek()) {
                (None, None) => return Ok(page),
                (Some((kept_key, _)), Some((wrote_key, _))) if *kept_key < wrote_key.as_slice() => {
                    let (key, value) = kept.next().expect("it was just seen");
                    (key, Some(value))
                }
                (Some(_), None) => {
                    let (key, value) = kept.next().expect("it was just seen");
                    (key, Some(value))
                }
                (kept_too, Some((wrote_key, _))) => {
                    if kept_too.is_some_and(|(key, _)| *key == wrote_key.as_slice()) {
                        kept.next();
                    }
                    let (key, value) = wrote.next().expect("it was just seen");
                    (key.as_slice(), value.as_deref())
                }
            };
            if !key.starts_with(&scan.prefix) {
                return Ok(page);
            }
            if page.rows.len() >= most || length >= limits::PAGE {
                page.more = true;
                return Ok(page);
            }
            look()?;
            if let Some(value) = value {
                let row = Row {
                    key: key.to_vec(),
                    value: value.to_vec(),
                };
                length += row.encoded_len();
                page.rows.push(row);
            }
        }
    }
}

fn taken_up(key: &[u8], value: &[u8]) -> u64 {
    // Each is bounded, far below what the number holds.
    u64::try_from(key.len() + value.len()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cluster that has nothing but the plugin's rows.
    #[derive(Default)]
    struct Has(BTreeMap<Vec<u8>, Vec<u8>>);

    impl Cluster for Has {
        fn setting(&self, _: &str) -> Option<&str> {
            None
        }

        fn row(&self, key: &[u8]) -> Option<&[u8]> {
            self.0.get(key).map(Vec::as_slice)
        }

        fn rows<'a>(
            &'a self,
            from: Bound<&'a [u8]>,
        ) -> Box<dyn Iterator<Item = (&'a [u8], &'a [u8])> + 'a> {
            Box::new(
                self.0
                    .range::<[u8], _>((from, Bound::Unbounded))
                    .map(|(key, value)| (key.as_slice(), value.as_slice())),
            )
        }

        fn held(&self) -> Held {
            Held {
                rows: u32::try_from(self.0.len()).expect("few"),
                bytes: self.0.iter().map(|(key, value)| taken_up(key, value)).sum(),
            }
        }
    }

    fn has(rows: &[(&str, &str)]) -> Has {
        Has(rows
            .iter()
            .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .collect())
    }

    /// The rows a scan gives, as `key=value`, and whether there may be more.
    fn scanned(own: &Own<'_>, prefix: &str, after: Option<&str>, most: u32) -> (Vec<String>, bool) {
        let scan = Scan {
            prefix: prefix.as_bytes().to_vec(),
            after: after.map(|after| after.as_bytes().to_vec()),
            most,
        };
        let page = own
            .scan(&scan, || Ok::<(), std::convert::Infallible>(()))
            .expect("nothing stops it");
        let rows = page
            .rows
            .iter()
            .map(|row| {
                format!(
                    "{}={}",
                    String::from_utf8_lossy(&row.key),
                    String::from_utf8_lossy(&row.value)
                )
            })
            .collect();
        (rows, page.more)
    }

    fn all(own: &Own<'_>) -> Vec<String> {
        scanned(own, "", None, 0).0
    }

    #[test]
    fn a_plugin_reads_what_it_just_wrote() {
        let cluster = has(&[("a", "1"), ("b", "2"), ("d", "4")]);
        let mut own = Own::of(&cluster);
        assert_eq!(all(&own), ["a=1", "b=2", "d=4"]);
        assert!(own.put(b"c", b"3"));
        assert!(own.put(b"b", b"two"));
        assert!(own.delete(b"a"));
        assert!(!own.delete(b"a"), "it is gone");
        assert!(!own.delete(b"z"), "it never was");
        assert_eq!(all(&own), ["b=two", "c=3", "d=4"]);
        assert_eq!(own.get(b"a"), None);
        assert_eq!(own.get(b"b"), Some(&b"two"[..]));
        assert_eq!(own.get(b"d"), Some(&b"4"[..]));
        // One that is deleted and written again is there again, once.
        assert!(own.put(b"a", b""));
        assert_eq!(all(&own), ["a=", "b=two", "c=3", "d=4"]);
        assert!(own.delete(b"d"));
        assert!(own.delete(b"c"));
        assert_eq!(all(&own), ["a=", "b=two"]);
        let wrote = own.wrote();
        assert_eq!(wrote.held, Held { rows: 2, bytes: 5 });
        assert_eq!(wrote.rows.len(), 4);
        assert_eq!(wrote.rows[&b"c"[..]], None);
    }

    #[test]
    fn what_is_written_equals_a_map_written_the_same_way() {
        let mut dice = 0x9e37_79b9_7f4a_7c15_u64;
        let mut roll = |most: u64| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            dice % most
        };
        for _ in 0..200 {
            let start: Vec<(String, String)> = (0..roll(8))
                .map(|_| (format!("k{}", roll(12)), "s".repeat(roll(4) as usize)))
                .collect();
            let start: Vec<(&str, &str)> = start
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            let cluster = has(&start);
            let mut own = Own::of(&cluster);
            let mut map = cluster.0.clone();
            for _ in 0..30 {
                let key = format!("k{}", roll(12)).into_bytes();
                match roll(3) {
                    0 => assert_eq!(own.delete(&key), map.remove(&key).is_some()),
                    _ => {
                        let value = "w".repeat(roll(5) as usize).into_bytes();
                        assert!(own.put(&key, &value));
                        map.insert(key.clone(), value);
                    }
                }
                assert_eq!(own.get(&key), map.get(&key).map(Vec::as_slice));
            }
            let after = Has(map);
            assert_eq!(all(&own), all(&Own::of(&after)));
            // Page by page it is the same.
            for most in 1..4 {
                let (mut paged, mut last) = (Vec::new(), None::<String>);
                loop {
                    let (rows, more) = scanned(&own, "k1", last.as_deref(), most);
                    last = rows
                        .last()
                        .map(|row| String::from(row.split('=').next().expect("a key")))
                        .or(last);
                    paged.extend(rows);
                    if !more {
                        break;
                    }
                }
                assert_eq!(paged, scanned(&Own::of(&after), "k1", None, 0).0);
            }
            assert_eq!(own.wrote().held, after.held());
        }
    }

    #[test]
    fn a_scan_keeps_to_its_prefix() {
        let cluster = has(&[("a", ""), ("b/1", ""), ("b/2", ""), ("b/3", ""), ("c", "")]);
        let own = Own::of(&cluster);
        let rows = |prefix, after, most| scanned(&own, prefix, after, most);
        assert_eq!(rows("b/", None, 0).0, ["b/1=", "b/2=", "b/3="]);
        assert_eq!(rows("b/", Some("b/1"), 1).0, ["b/2="]);
        assert!(rows("b/", Some("b/1"), 1).1, "b/3 is left");
        assert_eq!(rows("b/", Some("b/3"), 1), (vec![], false));
        // A place before the prefix is a place before its first row.
        assert_eq!(rows("b/", Some("a"), 0).0.len(), 3);
        assert_eq!(rows("b/", Some("z"), 0).0.len(), 0);
        assert_eq!(rows("x", None, 0), (vec![], false));
    }

    #[test]
    fn rows_are_bounded_each_and_all_together() {
        let cluster = Has::default();
        let mut own = Own::of(&cluster);
        assert!(!own.put(b"", b"no key"));
        assert!(!own.put(&[b'k'; limits::ROW_KEY + 1], b""));
        assert!(!own.put(b"k", &vec![0; limits::ROW_VALUE + 1]));
        assert_eq!(own.wrote.held, Held::default(), "nothing was written");
        assert!(own.put(&[b'k'; limits::ROW_KEY], &vec![0; limits::ROW_VALUE]));
        assert!(own.delete(&[b'k'; limits::ROW_KEY]));
        let mut written = 0;
        while own.put(format!("{written:04}").as_bytes(), &[0; 64 << 10]) {
            written += 1;
        }
        assert_eq!(written, 127, "8 MiB hold no 128 of them with their keys");
        assert!(own.put(b"0000", b"less"), "one is made smaller");
        assert!(own.put(b"more", &vec![0; 60_000]), "so there is room again");
        let mut own = Own::of(&cluster);
        for at in 0..limits::ROWS {
            assert!(own.put(format!("{at:05}").as_bytes(), b""));
        }
        assert!(!own.put(b"one more", b""));
        assert!(own.put(b"00000", b"another value"), "it is one of them");
        assert!(own.delete(b"00001") && own.put(b"one more", b""));
    }

    #[test]
    fn a_page_ends_once_it_is_full() {
        let cluster = Has((0..10_u8).map(|at| (vec![at], vec![at; 20_000])).collect());
        let own = Own::of(&cluster);
        let mut looked = 0;
        let page = own.scan(&Scan::default(), || {
            looked += 1;
            Ok::<(), ()>(())
        });
        let page = page.expect("nothing stops it");
        assert_eq!((page.rows.len(), page.more, looked), (4, true, 4));
        // One that is longer than a page alone is still given.
        let cluster = Has((0..3_u8)
            .map(|at| (vec![at], vec![at; limits::ROW_VALUE]))
            .collect());
        let page = Own::of(&cluster).scan(&Scan::default(), || Ok::<(), ()>(()));
        let page = page.expect("nothing stops it");
        assert_eq!((page.rows.len(), page.more), (1, true));
        // A look that is refused ends it.
        assert_eq!(
            Own::of(&cluster).scan(&Scan::default(), || Err("no fuel")),
            Err("no fuel")
        );
    }
}
