//! What a plugin asks virtax for while it is asked itself: what it is
//! answered, what that costs, and what stops it.

mod written;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Bound;

use lockstep_host::limits::{self, fuel, price};
use lockstep_host::{CallKind, Cluster, Failure, Held, Placed, Plugin, Ran, Wrote};
use lockstep_types::{
    Answer, Kind, Label, Level, Page, Query, Record, Row, Rows, Scan, Total, Value, Verdict, names,
    packed,
};
use prost::Message;
use written::{Written, manifest, manifest_with_calls, text};

/// A cluster in which whatever is asked meets a fault of our own.
struct Faulty;

impl Cluster for Faulty {
    fn setting(&self, _: &str) -> Option<&str> {
        panic!("no setting")
    }

    fn thing(&self, _: Kind, _: &str) -> Option<Vec<u8>> {
        panic!("no thing")
    }

    fn things<'a>(
        &'a self,
        _: Kind,
        _: Option<(&'a str, &'a str)>,
        _: Option<&'a str>,
    ) -> Box<dyn Iterator<Item = Option<(String, Vec<u8>)>> + 'a> {
        Box::new(std::iter::from_fn(|| panic!("no things")))
    }

    fn total(&self, _: &str, _: &str) -> Total {
        panic!("no total")
    }

    fn row(&self, _: &[u8]) -> Option<&[u8]> {
        panic!("no row")
    }

    fn rows<'a>(
        &'a self,
        _: Bound<&'a [u8]>,
    ) -> Box<dyn Iterator<Item = (&'a [u8], &'a [u8])> + 'a> {
        panic!("no rows")
    }

    fn log(&self, _: Level, _: &str) {
        panic!("no log")
    }
}

/// A cluster of a few things, each only the bytes a plugin would be given.
#[derive(Default)]
struct Has {
    machines: BTreeMap<String, (&'static str, Vec<u8>)>,
    rows: BTreeMap<Vec<u8>, Vec<u8>>,
    log: RefCell<Vec<(Level, String)>>,
}

impl Has {
    fn machine(mut self, id: &str, team: &'static str, seen: &[u8]) -> Self {
        self.machines
            .insert(String::from(id), (team, seen.to_vec()));
        self
    }

    fn row(mut self, key: &str, value: &str) -> Self {
        self.rows
            .insert(key.as_bytes().to_vec(), value.as_bytes().to_vec());
        self
    }
}

impl Cluster for Has {
    fn setting(&self, key: &str) -> Option<&str> {
        (key == "set").then_some("a value")
    }

    fn thing(&self, kind: Kind, id: &str) -> Option<Vec<u8>> {
        let machine = self.machines.get(id).filter(|_| kind == Kind::Machine);
        machine.map(|(_, seen)| seen.clone())
    }

    fn things<'a>(
        &'a self,
        kind: Kind,
        label: Option<(&'a str, &'a str)>,
        after: Option<&'a str>,
    ) -> Box<dyn Iterator<Item = Option<(String, Vec<u8>)>> + 'a> {
        let after = after.unwrap_or_default();
        Box::new(
            self.machines
                .iter()
                .filter(move |(id, _)| kind == Kind::Machine && id.as_str() > after)
                .map(move |(id, (team, seen))| {
                    label
                        .is_none_or(|label| label == ("team", *team))
                        .then(|| (id.clone(), seen.clone()))
                }),
        )
    }

    fn total(&self, key: &str, value: &str) -> Total {
        let machines = self
            .machines
            .values()
            .filter(|(team, _)| (key, value) == ("team", *team))
            .count();
        Total {
            machines: machines as u64,
            cpus: 2 * machines as u64,
            memory: 3 * machines as u64,
        }
    }

    fn row(&self, key: &[u8]) -> Option<&[u8]> {
        self.rows.get(key).map(Vec::as_slice)
    }

    fn rows<'a>(
        &'a self,
        from: Bound<&'a [u8]>,
    ) -> Box<dyn Iterator<Item = (&'a [u8], &'a [u8])> + 'a> {
        Box::new(
            self.rows
                .range::<[u8], _>((from, Bound::Unbounded))
                .map(|(key, value)| (key.as_slice(), value.as_slice())),
        )
    }

    fn held(&self) -> Held {
        Held {
            rows: self.rows.len() as u32,
            bytes: self
                .rows
                .iter()
                .map(|(key, value)| (key.len() + value.len()) as u64)
                .sum(),
        }
    }

    fn log(&self, level: Level, line: &str) {
        self.log.borrow_mut().push((level, String::from(line)));
    }
}

const EVERY_IMPORT: &str = r#"
    (import "virtax" "config_get" (func $config_get (param i32 i32 i32 i32) (result i32)))
    (import "virtax" "get" (func $get (param i32 i32 i32 i32 i32) (result i32)))
    (import "virtax" "list" (func $list (param i32 i32 i32 i32 i32) (result i32)))
    (import "virtax" "total" (func $total (param i32 i32 i32 i32 i32 i32) (result i32)))
    (import "virtax" "kv_get" (func $kv_get (param i32 i32 i32 i32) (result i32)))
    (import "virtax" "kv_scan" (func $kv_scan (param i32 i32 i32 i32) (result i32)))
    (import "virtax" "kv_put" (func $kv_put (param i32 i32 i32 i32) (result i32)))
    (import "virtax" "kv_delete" (func $kv_delete (param i32 i32) (result i32)))
    (import "virtax" "log" (func $log (param i32 i32 i32)))"#;

/// Where a test's own data starts in the module's memory, and where the
/// module is answered.
const DATA: u32 = 0x4000;
const INTO: u32 = 0x8000;

/// A module with every hook there is. `body` is that of `admit`, and answers
/// an i64; `init` and `call` do the same; `place` and `event` drop what it
/// answers. `data` stands at [`DATA`].
fn module(body: &str, data: &[u8]) -> Plugin {
    let data: String = data.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let module = text(&format!(
        r#"(module {EVERY_IMPORT}
            (memory (export "memory") 4 4)
            (data (i32.const {DATA}) "{data}")
            (func (export "vx_alloc") (param i32) (result i32) i32.const 1024)
            (func $does (param i32 i32) (result i64) (local $n i32) {body})
            (func (export "vx_admit") (param i32 i32) (result i64)
                (call $does (local.get 0) (local.get 1)))
            (func (export "vx_init") (param i32 i32) (result i64)
                (call $does (local.get 0) (local.get 1)))
            (func (export "vx_call") (param i32 i32) (result i64)
                (call $does (local.get 0) (local.get 1)))
            (func (export "vx_place") (param i32 i32) (result i32)
                (drop (call $does (local.get 0) (local.get 1))) i32.const -1)
            (func (export "vx_event") (param i32 i32)
                (drop (call $does (local.get 0) (local.get 1))))
            {})"#,
        manifest_with_calls(r#"\"place\",\"init\",\"admit\",\"event\",\"call\""#)
    ));
    Plugin::new(&module).expect("a plugin")
}

/// Asks `plugin` at `admit`, twice, and holds that both come to the same.
#[track_caller]
fn admits(plugin: &Plugin, cluster: &Has) -> Ran<Verdict> {
    let first = plugin.admit(b"input", cluster).expect("this node runs it");
    let again = plugin.admit(b"input", cluster).expect("this node runs it");
    assert_eq!(again, first);
    first
}

/// What `call`, one of the functions that answer a length, answers with
/// `room`: that length, and what it wrote at [`INTO`]. The module hands what
/// was written back as the words it refuses with.
#[track_caller]
fn answered(call: &str, data: &[u8], room: u32, cluster: &Has) -> (i32, Vec<u8>) {
    // Words are text, so what was written comes back in hex.
    let hex = r#"
        (local $at i32) (local $to i32)
        (local.set $n CALL)
        (local.set $to (i32.const 0x30003))
        (loop $next
            (i32.store8 (local.get $to) (call $digit (i32.shr_u (i32.load8_u (i32.add (i32.const INTO) (local.get $at))) (i32.const 4))))
            (i32.store8 (i32.add (local.get $to) (i32.const 1)) (call $digit (i32.and (i32.load8_u (i32.add (i32.const INTO) (local.get $at))) (i32.const 15))))
            (local.set $to (i32.add (local.get $to) (i32.const 2)))
            (local.set $at (i32.add (local.get $at) (i32.const 1)))
            (br_if $next (i32.lt_u (local.get $at) (i32.const 400))))
        ;; Field 1 of the verdict, 800 bytes long.
        (i32.store8 (i32.const 0x30000) (i32.const 0x0a))
        (i32.store8 (i32.const 0x30001) (i32.const 0xa0))
        (i32.store8 (i32.const 0x30002) (i32.const 0x06))
        (i64.const 0x0003000000000323)"#
        .replace("CALL", &call.replace("ROOM", &room.to_string()))
        .replace("INTO", &INTO.to_string());
    let data: String = data.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let module = |body: &str| {
        text(&format!(
            r#"(module {EVERY_IMPORT}
                (memory (export "memory") 4 4)
                (data (i32.const {DATA}) "{data}")
                (func $digit (param i32) (result i32)
                    (i32.add (local.get 0) (select (i32.const 48) (i32.const 87) (i32.lt_u (local.get 0) (i32.const 10)))))
                (func (export "vx_alloc") (param i32) (result i32) i32.const 1024)
                (func (export "vx_admit") (param i32 i32) (result i64) (local $n i32) {body})
                {})"#,
            manifest(r#"\"admit\""#)
        ))
    };
    let whole = Plugin::new(&module(&hex)).expect("a plugin");
    let words = match admits(&whole, cluster).answer {
        Ok(Verdict {
            refused: Some(words),
        }) => words,
        other => panic!("{call}: {other:?}"),
    };
    let written: Vec<u8> = (0..words.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&words[at..at + 2], 16).expect("hex"))
        .collect();
    let length = length_of(call, &data, room, cluster);
    let known = usize::try_from(length).unwrap_or(0).min(400);
    let known = match room.cast_signed() < length {
        true => 0,
        false => known,
    };
    assert!(
        written[known..].iter().all(|byte| *byte == 0),
        "{call} wrote past its answer"
    );
    (length, written[..known].to_vec())
}

/// The length a call answers, which the module refuses with, in hex.
fn length_of(call: &str, data: &str, room: u32, cluster: &Has) -> i32 {
    let module = text(&format!(
        r#"(module {EVERY_IMPORT}
            (memory (export "memory") 4 4)
            (data (i32.const {DATA}) "{data}")
            (func (export "vx_alloc") (param i32) (result i32) i32.const 1024)
            (func (export "vx_admit") (param i32 i32) (result i64) (local $n i32)
                (local.set $n {})
                ;; Field 1 of the verdict, eight digits long.
                (i32.store8 (i32.const 0x20000) (i32.const 0x0a))
                (i32.store8 (i32.const 0x20001) (i32.const 0x08))
                (i32.store (i32.const 0x20002) (call $hex (i32.shr_u (local.get $n) (i32.const 16))))
                (i32.store (i32.const 0x20006) (call $hex (local.get $n)))
                (i64.const 0x000200000000000a))
            (func $digit (param i32) (result i32)
                (local.set 0 (i32.and (local.get 0) (i32.const 15)))
                (i32.add (local.get 0) (select (i32.const 48) (i32.const 87) (i32.lt_u (local.get 0) (i32.const 10)))))
            ;; Four digits of the low half, the first of them lowest.
            (func $hex (param i32) (result i32)
                (i32.or (i32.or (call $digit (i32.shr_u (local.get 0) (i32.const 12)))
                                (i32.shl (call $digit (i32.shr_u (local.get 0) (i32.const 8))) (i32.const 8)))
                        (i32.or (i32.shl (call $digit (i32.shr_u (local.get 0) (i32.const 4))) (i32.const 16))
                                (i32.shl (call $digit (local.get 0)) (i32.const 24)))))
            {})"#,
        call.replace("ROOM", &room.to_string()),
        manifest(r#"\"admit\""#)
    ));
    let plugin = Plugin::new(&module).expect("a plugin");
    match admits(&plugin, cluster).answer {
        Ok(Verdict {
            refused: Some(words),
        }) => u32::from_str_radix(&words, 16)
            .expect("a number in hex")
            .cast_signed(),
        other => panic!("{call}: {other:?}"),
    }
}

fn some() -> Has {
    Has::default()
        .machine("m1", "blue", b"one")
        .machine("m2", "red", b"two")
        .machine("m3", "blue", b"three")
        .row("k/a", "1")
        .row("k/b", "22")
        .row("other", "3")
}

#[test]
fn one_thing_is_looked_at_by_its_kind_and_its_id() {
    let get = |kind: i32, id: &str, room| {
        let call = format!(
            "(call $get (i32.const {kind}) (i32.const {DATA}) (i32.const {}) (i32.const {INTO}) (i32.const ROOM))",
            id.len()
        );
        answered(&call, id.as_bytes(), room, &some())
    };
    assert_eq!(get(1, "m3", 100), (5, b"three".to_vec()));
    assert_eq!(get(1, "m3", 5), (5, b"three".to_vec()), "just enough room");
    assert_eq!(get(1, "m3", 4), (5, Vec::new()), "too little: its length");
    assert_eq!(get(1, "m4", 100), (-1, Vec::new()));
    assert_eq!(get(1, "", 100), (-1, Vec::new()));
    assert_eq!(get(3, "m3", 100), (-1, Vec::new()), "no disk has that id");
}

#[test]
fn things_are_listed_page_by_page_in_the_order_of_their_ids() {
    let list = |query: Query| {
        let query = query.encode_to_vec();
        let call = format!(
            "(call $list (i32.const 1) (i32.const {DATA}) (i32.const {}) (i32.const {INTO}) (i32.const ROOM))",
            query.len()
        );
        let (length, page) = answered(&call, &query, 400, &some());
        assert_eq!(usize::try_from(length), Ok(page.len()));
        let page = Page::decode(page.as_slice()).expect("a page");
        let things: Vec<String> = page
            .things
            .iter()
            .map(|thing| String::from_utf8_lossy(thing).into_owned())
            .collect();
        (things, page.next)
    };
    let label = |value: &str| {
        Some(Label {
            key: String::from("team"),
            value: String::from(value),
        })
    };
    let after = |id: &str| Some(String::from(id));
    assert_eq!(
        list(Query::default()),
        (vec!["one".into(), "two".into(), "three".into()], None)
    );
    let first = Query {
        most: 1,
        label: label("blue"),
        ..Query::default()
    };
    assert_eq!(list(first.clone()), (vec!["one".into()], after("m1")));
    let second = Query {
        after: after("m1"),
        ..first
    };
    assert_eq!(list(second), (vec!["three".into()], None));
    let none = Query {
        label: label("green"),
        ..Query::default()
    };
    assert_eq!(list(none), (vec![], None));
}

#[test]
fn a_label_s_machines_are_counted() {
    let total = |key: &str, value: &str| {
        let call = format!(
            "(call $total (i32.const {DATA}) (i32.const {}) (i32.const {}) (i32.const {}) (i32.const {INTO}) (i32.const ROOM))",
            key.len(),
            DATA as usize + key.len(),
            value.len()
        );
        let (_, total) = answered(&call, format!("{key}{value}").as_bytes(), 100, &some());
        let Total {
            machines,
            cpus,
            memory,
        } = Total::decode(total.as_slice()).expect("a total");
        (machines, cpus, memory)
    };
    assert_eq!(total("team", "blue"), (2, 4, 6));
    assert_eq!(total("team", "red"), (1, 2, 3));
    assert_eq!(total("team", "green"), (0, 0, 0));
    assert_eq!(total("other", "blue"), (0, 0, 0));
}

/// The rows a scan with `prefix` gives, after `writes` was done.
fn scanned(writes: &str, data: &[u8], cluster: &Has) -> (Vec<Row>, Ran<Verdict>) {
    let ran = admits(&module(&format!("{writes} (i64.const 0)"), data), cluster);
    let mut rows = cluster.rows.clone();
    for (key, value) in ran.wrote.rows.clone() {
        match value {
            Some(value) => rows.insert(key, value),
            None => rows.remove(&key),
        };
    }
    let rows = rows
        .into_iter()
        .map(|(key, value)| Row { key, value })
        .collect();
    (rows, ran)
}

#[test]
fn a_plugin_s_own_rows_are_read_and_written() {
    let kv_get = |key: &str| {
        let call = format!(
            "(call $kv_get (i32.const {DATA}) (i32.const {}) (i32.const {INTO}) (i32.const ROOM))",
            key.len()
        );
        answered(&call, key.as_bytes(), 100, &some())
    };
    assert_eq!(kv_get("k/b"), (2, b"22".to_vec()));
    assert_eq!(kv_get("k/c"), (-1, Vec::new()));
    let scan = Scan {
        prefix: b"k/".to_vec(),
        ..Scan::default()
    }
    .encode_to_vec();
    let call = format!(
        "(call $kv_scan (i32.const {DATA}) (i32.const {}) (i32.const {INTO}) (i32.const ROOM))",
        scan.len()
    );
    let (_, rows) = answered(&call, &scan, 100, &some());
    let rows = Rows::decode(rows.as_slice()).expect("rows");
    let keys: Vec<&[u8]> = rows.rows.iter().map(|row| row.key.as_slice()).collect();
    assert_eq!((keys, rows.more), (vec![&b"k/a"[..], b"k/b"], false));

    // "k/a" is at DATA, "k/c" after it, and "new" after that.
    let put = |key: u32, value: u32, length: u32| {
        format!(
            "(drop (call $kv_put (i32.const {}) (i32.const 3) (i32.const {}) (i32.const {length})))",
            DATA + key,
            DATA + value
        )
    };
    let delete = format!("(drop (call $kv_delete (i32.const {DATA}) (i32.const 3)))");
    let writes = format!("{}{}{delete}", put(0, 6, 3), put(3, 6, 2));
    let (rows, ran) = scanned(&writes, b"k/ak/cnew", &some());
    let rows: Vec<(&[u8], &[u8])> = rows
        .iter()
        .map(|row| (row.key.as_slice(), row.value.as_slice()))
        .collect();
    assert_eq!(
        rows,
        [(&b"k/b"[..], &b"22"[..]), (b"k/c", b"ne"), (b"other", b"3")]
    );
    assert_eq!(ran.wrote.held, Held { rows: 3, bytes: 16 });
}

/// What a plugin wrote before it was stopped is not written.
#[test]
fn a_plugin_that_fails_has_written_nothing() {
    let put = format!(
        "(drop (call $kv_put (i32.const {DATA}) (i32.const 3) (i32.const {DATA}) (i32.const 3)))"
    );
    let ran = admits(&module(&format!("{put} unreachable"), b"key"), &some());
    assert_eq!(ran.answer, Err(Failure::Stopped));
    assert_eq!(ran.wrote, lockstep_host::Wrote::default());
    // One that refuses has, and it is the caller's to let that stand or not.
    let refuses = format!("{put} (i64.const {})", packed(DATA + 3, 3));
    let ran = admits(&module(&refuses, b"key\x0a\x01w"), &some());
    assert_eq!(
        ran.answer,
        Ok(Verdict {
            refused: Some(String::from("w"))
        })
    );
    assert_eq!(ran.wrote.rows.len(), 1);
}

/// `place` is asked for each of many machines, and only reads what is its
/// own; a query writes nothing, as one node alone answers it; everything else
/// may do all there is.
#[test]
fn a_hook_uses_what_it_may_and_nothing_else() {
    let four = "(i32.const 0x4000) (i32.const 0) (i32.const 0x8000) (i32.const 9)";
    let everywhere = [
        format!("(drop (call $config_get {four}))"),
        format!("(drop (call $get (i32.const 1) {four}))"),
        format!("(drop (call $kv_get {four}))"),
        format!("(drop (call $kv_scan {four}))"),
        String::from("(call $log (i32.const 1) (i32.const 0) (i32.const 0))"),
    ];
    let not_at_place = [
        format!("(drop (call $list (i32.const 1) {four}))"),
        format!("(drop (call $total (i32.const 0) (i32.const 0) {four}))"),
        format!("(drop (call $kv_put {four}))"),
        String::from("(drop (call $kv_delete (i32.const 0) (i32.const 0)))"),
    ];
    for call in everywhere.iter().chain(&not_at_place) {
        let plugin = module(&format!("{call} (i64.const 0)"), b"");
        let cluster = some();
        let allowed = Ok(Verdict::default());
        assert_eq!(admits(&plugin, &cluster).answer, allowed, "{call}");
        let init = plugin.init(b"input", &cluster).expect("it runs");
        assert_eq!(init.answer, allowed, "{call}");
        let place = plugin.place(b"input", 3, &cluster).expect("it runs");
        let expected = match not_at_place.contains(call) {
            true => Err(Failure::Misused),
            false => Ok(Placed::NoOpinion),
        };
        assert_eq!(place.answer, expected, "{call}");
        let event = plugin.event(b"input", None, &cluster).expect("it runs");
        assert_eq!(event.answer, Ok(()), "{call}");
        let called = |kind| {
            let ran = plugin.call(kind, b"input", &cluster).expect("it runs");
            ran.answer
        };
        assert_eq!(called(CallKind::Command), Ok(Answer::default()), "{call}");
        let expected = match call.contains("$kv_put") || call.contains("$kv_delete") {
            true => Err(Failure::Misused),
            false => Ok(Answer::default()),
        };
        assert_eq!(called(CallKind::Query), expected, "{call}");
    }
}

/// A change that alters much is told in parts, and what a plugin writes at
/// one is there at the next; it all counts, or none of it does.
#[test]
fn an_event_goes_on_where_the_part_before_it_left_off() {
    // Adds one to the byte the row `n` holds, and stops at the fourth.
    let counts = format!(
        r#"(drop (call $kv_get (i32.const {DATA}) (i32.const 1) (i32.const {INTO}) (i32.const 1)))
        (local.set $n (i32.add (i32.load8_u (i32.const {INTO})) (i32.const 1)))
        (if (i32.eq (local.get $n) (i32.const 4)) (then unreachable))
        (i32.store8 (i32.const {INTO}) (local.get $n))
        (drop (call $kv_put (i32.const {DATA}) (i32.const 1) (i32.const {INTO}) (i32.const 1)))
        (i64.const 0)"#
    );
    let plugin = module(&counts, b"n");
    let cluster = some();
    let told = |before: Option<Wrote>| {
        let ran = plugin.event(b"input", before, &cluster).expect("it runs");
        (ran.answer, ran.wrote)
    };
    let mut before = None;
    for part in 1..=3 {
        let (answer, wrote) = told(before);
        assert_eq!(answer, Ok(()));
        let row = wrote.rows.get(&b"n"[..]).cloned().flatten();
        assert_eq!(row, Some(vec![part]), "part {part}");
        assert_eq!(wrote.held.rows, cluster.held().rows + 1);
        assert_eq!(wrote.held.bytes, cluster.held().bytes + 2);
        before = Some(wrote);
    }
    assert_eq!(told(before), (Err(Failure::Stopped), Wrote::default()));
}

#[test]
fn a_call_is_answered_with_a_table() {
    let answer = |message: &[u8]| {
        let answer = packed(DATA, u32::try_from(message.len()).expect("short"));
        let plugin = module(&format!("(i64.const {answer})"), message);
        let ran = plugin.call(CallKind::Query, b"input", &some());
        ran.expect("it runs").answer
    };
    let table = |name: &str, value: &str| Answer {
        refused: None,
        rows: vec![
            Record {
                values: vec![Value {
                    name: String::from(name),
                    value: String::from(value),
                }],
            };
            2
        ],
    };
    let blue = table("team", "blue é");
    assert_eq!(answer(&blue.encode_to_vec()), Ok(blue));
    // What is not to stand on a terminal does not.
    let odd = answer(&table("te\u{1b}[2Jam", "a\nb").encode_to_vec());
    assert_eq!(odd, Ok(table("te [2Jam", "a b")));
    let refuses = |words: &str| Answer {
        refused: Some(String::from(words)),
        rows: vec![],
    };
    let refused = answer(&refuses("no such\nteam").encode_to_vec());
    assert_eq!(refused, Ok(refuses("no such team")));
    let long = refuses(&"w".repeat(limits::REFUSAL + 1)).encode_to_vec();
    assert_eq!(answer(&long), Err(Failure::TooLong));
    assert_eq!(answer(b"\x12\xff"), Err(Failure::Answer));
}

/// Nothing a plugin does ends later than its fuel does.
#[test]
fn each_hook_has_a_budget_of_its_own() {
    let endless = module("(loop $on (br $on)) (i64.const 0)", b"");
    let cluster = some();
    let used = [
        endless.init(b"i", &cluster).expect("it runs").fuel,
        endless.admit(b"i", &cluster).expect("it runs").fuel,
        endless.event(b"i", None, &cluster).expect("it runs").fuel,
        endless
            .call(CallKind::Command, b"i", &cluster)
            .expect("it runs")
            .fuel,
        endless
            .call(CallKind::Query, b"i", &cluster)
            .expect("it runs")
            .fuel,
    ];
    let budgets = [
        fuel::INIT,
        fuel::ADMIT,
        fuel::EVENT,
        fuel::COMMAND,
        fuel::QUERY,
    ];
    assert_eq!(used, budgets);
}

#[test]
fn a_question_nobody_can_read_stops_the_plugin() {
    let stopped = |call: &str| {
        let plugin = module(&format!("(drop {call}) (i64.const 0)"), b"\xff\xff\xff\xff");
        admits(&plugin, &some()).answer
    };
    let four = "(i32.const 0x4000) (i32.const 4) (i32.const 0x8000) (i32.const 9)";
    for kind in [0, 6, -1] {
        for call in ["get", "list"] {
            let call = format!("(call ${call} (i32.const {kind}) {four})");
            assert_eq!(stopped(&call), Err(Failure::Misused), "{call}");
        }
    }
    for call in ["(call $list (i32.const 1)", "(call $kv_scan"] {
        assert_eq!(stopped(&format!("{call} {four})")), Err(Failure::Misused));
    }
    for level in [0, 4] {
        let call =
            format!("(call $log (i32.const {level}) (i32.const 0) (i32.const 0)) (i64.const 0)");
        let ran = admits(&module(&call, b""), &some());
        assert_eq!(ran.answer, Err(Failure::Misused), "level {level}");
    }
    // An id or a key that is no text names nothing, and is no fault.
    let get = stopped(&format!("(call $get (i32.const 1) {four})"));
    assert_eq!(get, Ok(Verdict::default()));
}

#[test]
fn a_pointer_that_is_none_stops_every_function() {
    let past = "(i32.const 0x3fffe) (i32.const 8)";
    let room = "(i32.const 0x40000) (i32.const 0x100)";
    let good = "(i32.const 0x4000) (i32.const 2)";
    for call in [
        format!("(call $get (i32.const 1) {past} {room})"),
        format!("(call $get (i32.const 1) {good} {room})"),
        format!("(call $list (i32.const 1) {past} {room})"),
        format!("(call $list (i32.const 1) (i32.const 0) (i32.const 0) {room})"),
        format!("(call $total {past} {good} {room})"),
        format!("(call $total {good} {past} {room})"),
        format!("(call $kv_get {past} {room})"),
        format!("(call $kv_get (i32.const 0x4002) (i32.const 3) {room})"),
        format!("(call $kv_scan {past} {room})"),
        format!("(call $kv_scan (i32.const 0) (i32.const 0) {room})"),
        format!("(call $kv_put {past} {good})"),
        format!("(call $kv_put {good} {past})"),
        format!("(call $kv_delete {past})"),
    ] {
        let plugin = module(&format!("(drop {call}) (i64.const 0)"), b"m3k/a");
        assert_eq!(
            admits(&plugin, &some()).answer,
            Err(Failure::Memory),
            "{call}"
        );
    }
    let log = module(
        "(call $log (i32.const 1) (i32.const -1) (i32.const 1)) (i64.const 0)",
        b"",
    );
    assert_eq!(admits(&log, &some()).answer, Err(Failure::Memory));
}

/// Every look at the state has its price, whether it finds what was asked
/// for or not, and so has every byte of what is found, whether the plugin has
/// room for it or not: the node did that work.
#[test]
fn asking_costs_what_it_makes_the_node_do() {
    let used = |body: &str, data: &[u8], cluster: &Has| {
        let ran = admits(&module(&format!("{body} (i64.const 0)"), data), cluster);
        assert_eq!(ran.answer, Ok(Verdict::default()), "{body}");
        ran.fuel
    };
    let nothing = used("", b"", &some());
    let costs = |body: &str, data: &[u8], cluster: &Has| used(body, data, cluster) - nothing;
    let near = |cost: u64, expected: u64| {
        assert!(
            (expected..expected + 30).contains(&cost),
            "{cost} {expected}"
        );
    };
    let get = |id: &str, room: u32| {
        let call = format!(
            "(drop (call $get (i32.const 1) (i32.const {DATA}) (i32.const {}) (i32.const {INTO}) (i32.const {room})))",
            id.len()
        );
        costs(&call, id.as_bytes(), &some())
    };
    let look = price::CALL + price::ROW;
    let told = price::TOLD + price::BYTE;
    near(get("m3", 100), look + 2 + 5 * told);
    assert_eq!(get("m3", 0), get("m3", 100), "with room or without");
    near(get("m4", 100), look + 2);
    // A list pays for each thing it looks at, those it leaves out too.
    let list = |query: &Query| {
        let query = query.encode_to_vec();
        let call = format!(
            "(drop (call $list (i32.const 1) (i32.const {DATA}) (i32.const {}) (i32.const {INTO}) (i32.const 0)))",
            query.len()
        );
        costs(&call, &query, &some()) - query.len() as u64
    };
    // Three things of 11 bytes, and two more bytes in the page for each.
    let all = 3 * price::ROW + 11 * told + 6;
    near(list(&Query::default()), price::CALL + all);
    let green = Query {
        label: Some(Label {
            key: String::from("team"),
            value: String::from("green"),
        }),
        ..Query::default()
    };
    near(list(&green), price::CALL + 3 * price::ROW);
    let one = Query {
        most: 1,
        ..Query::default()
    };
    // The page says after which it ends, too.
    near(list(&one), price::CALL + price::ROW + 3 * told + 2 + 4);
    let scan = format!(
        "(drop (call $kv_scan (i32.const 0) (i32.const 0) (i32.const {INTO}) (i32.const 0)))"
    );
    // Its own rows are given as they are kept.
    let rows = Rows {
        rows: [("k/a", "1"), ("k/b", "22"), ("other", "3")]
            .map(|(key, value)| Row {
                key: key.into(),
                value: value.into(),
            })
            .to_vec(),
        more: false,
    };
    let rows = 3 * price::ROW + rows.encoded_len() as u64;
    near(costs(&scan, b"", &some()), price::CALL + rows);
    let put = format!(
        "(drop (call $kv_put (i32.const {DATA}) (i32.const 3) (i32.const {DATA}) (i32.const 50)))"
    );
    near(
        costs(&put, &[b'x'; 50], &some()),
        price::CALL + price::KEPT + 53,
    );
    // One that is not there is no cheaper to delete.
    for key in [b"k/a", b"k/c"] {
        let delete = format!("(drop (call $kv_delete (i32.const {DATA}) (i32.const 3)))");
        near(costs(&delete, key, &some()), price::CALL + price::KEPT + 3);
    }

    // A walk ends where the fuel does: nobody lists a cluster for nothing.
    let many = (0..20_000).fold(Has::default(), |has, at| {
        has.machine(&format!("m{at:05}"), "blue", b"")
    });
    let call = format!(
        "(drop (call $list (i32.const 1) (i32.const {DATA}) (i32.const {}) (i32.const {INTO}) (i32.const 0))) (i64.const 0)",
        green.encoded_len()
    );
    let ran = admits(&module(&call, &green.encode_to_vec()), &many);
    assert_eq!((ran.answer, ran.fuel), (Err(Failure::Fuel), fuel::ADMIT));
}

#[test]
fn a_verdict_is_read_from_where_the_plugin_says() {
    let verdict = |answer: i64, data: &[u8]| {
        admits(&module(&format!("(i64.const {answer})"), data), &some()).answer
    };
    let refused = |words: &str| {
        Ok(Verdict {
            refused: Some(String::from(words)),
        })
    };
    let whole = |words: &str| {
        Verdict {
            refused: Some(String::from(words)),
        }
        .encode_to_vec()
    };
    let at = |message: &[u8]| packed(DATA, u32::try_from(message.len()).expect("short"));
    assert_eq!(
        verdict(0, b""),
        Ok(Verdict::default()),
        "it says nothing against it"
    );
    let message = whole("team blue has all it may have");
    assert_eq!(
        verdict(at(&message), &message),
        refused("team blue has all it may have")
    );
    // What is not to stand on a terminal does not.
    let message = whole("\u{1b}[2J line\nline\u{7}");
    assert_eq!(verdict(at(&message), &message), refused(" [2J line line "));
    let message = whole(&"é".repeat(limits::REFUSAL / 2));
    assert!(verdict(at(&message), &message).is_ok());
    let message = whole(&"w".repeat(limits::REFUSAL + 1));
    assert_eq!(verdict(at(&message), &message), Err(Failure::TooLong));
    assert_eq!(verdict(at(b"\x0a\xff"), b"\x0a\xff"), Err(Failure::Answer));
    assert_eq!(
        verdict(at(b"\x0a\x01\xff"), b"\x0a\x01\xff"),
        Err(Failure::Answer),
        "no text"
    );
    let most = u32::try_from(limits::ANSWER).expect("a length");
    assert_eq!(
        verdict(packed(0, most), b""),
        Err(Failure::Answer),
        "zeros are no message"
    );
    assert_eq!(verdict(packed(0, most + 1), b""), Err(Failure::TooLong));
    assert_eq!(verdict(-1, b""), Err(Failure::TooLong));
    assert_eq!(
        verdict(packed(4 << 16, 1), b""),
        Err(Failure::Memory),
        "past the end"
    );
    assert_eq!(verdict(packed(u32::MAX, 1), b""), Err(Failure::Memory));
}

#[test]
fn a_plugin_s_lines_are_bounded_and_fit_a_terminal() {
    let line = |level: i32, length: u32| {
        format!("(call $log (i32.const {level}) (i32.const {DATA}) (i32.const {length}))")
    };
    let logged = |body: &str, data: &[u8]| {
        let cluster = some();
        let plugin = module(&format!("{body} (i64.const 0)"), data);
        let ran = plugin.admit(b"input", &cluster).expect("it runs");
        assert_eq!(ran.answer, Ok(Verdict::default()));
        cluster.log.take()
    };
    assert_eq!(
        logged(&format!("{}{}", line(1, 4), line(3, 2)), b"a\nb\x1b"),
        [
            (Level::Warn, String::from("a b ")),
            (Level::Debug, String::from("a "))
        ]
    );
    let long = logged(&line(2, 2000), &[b'x'; 2000]);
    assert_eq!(long[0].1.len(), limits::LOG_LINE);
    assert_eq!(logged(&line(2, 1).repeat(40), b"x").len(), 32);
}

/// The names of the two sides are one list, and each is a function.
/// The engine calls the host from where a panic would end the whole program:
/// of every node, since each comes to the same change. It must stop there and
/// be this node's failure.
#[test]
fn a_fault_of_ours_while_a_plugin_asks_stops_the_node_and_not_the_program() {
    for (call, why) in [
        (format!("$config_get {DATA} 1 {INTO} 9"), "no setting"),
        (format!("$get 1 {DATA} 1 {INTO} 9"), "no thing"),
        (format!("$list 1 {DATA} 0 {INTO} 9"), "no things"),
        (format!("$total {DATA} 1 {DATA} 1 {INTO} 9"), "no total"),
        (format!("$kv_get {DATA} 1 {INTO} 9"), "no row"),
        (format!("$kv_scan {DATA} 0 {INTO} 9"), "no rows"),
        (format!("$kv_put {DATA} 1 {DATA} 1"), "no row"),
        (format!("$kv_delete {DATA} 1"), "no row"),
        (format!("$log 1 {DATA} 1"), "no log"),
    ] {
        let mut words = call.split(' ');
        let does = words.next().expect("a function");
        let given: String = words.map(|word| format!("(i32.const {word})")).collect();
        let answers = match does {
            "$log" => format!("(call {does} {given}) i64.const 0"),
            _ => format!("(drop (call {does} {given})) i64.const 0"),
        };
        let broken = module(&answers, b"k").admit(b"input", &Faulty);
        let broken = broken.expect_err("our own code failed").to_string();
        assert!(
            broken.ends_with(&format!("panicked: {why}")),
            "{call}: {broken}"
        );
    }
}

#[test]
fn every_function_there_is_can_be_imported() {
    for (name, params, results) in [
        (names::CONFIG_GET, 4, "(result i32)"),
        (names::GET, 5, "(result i32)"),
        (names::LIST, 5, "(result i32)"),
        (names::TOTAL, 6, "(result i32)"),
        (names::KV_GET, 4, "(result i32)"),
        (names::KV_SCAN, 4, "(result i32)"),
        (names::KV_PUT, 4, "(result i32)"),
        (names::KV_DELETE, 2, "(result i32)"),
        (names::LOG, 3, ""),
    ] {
        let import = |params: usize| {
            let params = "i32 ".repeat(params);
            String::leak(format!(
                r#"(import "virtax" "{name}" (func (param {params}) {results}))"#
            ))
        };
        let with = |imports: &'static str| Written {
            imports,
            ..Written::default()
        };
        let _ = with(import(params)).plugin();
        let why = with(import(params + 1)).refused();
        assert!(why.contains("as something else than it is"), "{why}");
    }
}
