//! Plugins nobody thought of. Dice put programs together out of all a module
//! may hold, and change bytes in them: whatever such a plugin does is its own
//! answer or its own failure, the same every time, and never this node's.
//!
//! `LOCKSTEP_PROGRAMS` says how many are tried, where more should be:
//! `LOCKSTEP_PROGRAMS=1000000 cargo test --release -p lockstep-host --test random`

mod written;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::atomic::{AtomicU64, Ordering};

use lockstep_host::limits::{self, fuel};
use lockstep_host::{Broken, CallKind, Cluster, Failure, Held, Plugin, Ran, Unfit, Wrote};
use lockstep_types::{Answer, Kind, Label, Query, Record, Scan, Total, Value, Verdict, packed};
use prost::Message;
use written::{manifest_with_calls, text};

fn programs() -> u64 {
    std::env::var("LOCKSTEP_PROGRAMS").map_or(400, |programs| programs.parse().expect("a number"))
}

/// What `does` says of the number of each program, on all the processors
/// there are.
fn of_each<T: Send>(does: impl Fn(u64) -> T + Sync) -> Vec<T> {
    let next = AtomicU64::new(0);
    let some = || {
        std::iter::from_fn(|| {
            let program = next.fetch_add(1, Ordering::Relaxed);
            (program < programs()).then(|| does(program))
        })
        .collect::<Vec<T>>()
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(some)).collect();
        let said = threads.into_iter().map(|thread| thread.join());
        said.flat_map(|said| said.unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect()
    })
}

struct Dice(u64);

impl Dice {
    fn of(seed: u64) -> Self {
        Self((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 24) % sides
    }

    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.roll(of.len() as u64) as usize]
    }

    /// Whether it is the one time in `times`.
    fn rarely(&mut self, times: u64) -> bool {
        self.roll(times) == 0
    }
}

/// A cluster of three machines, one setting and three rows.
struct Has {
    machines: BTreeMap<&'static str, (&'static str, Vec<u8>)>,
    rows: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl Has {
    fn some() -> Self {
        Self {
            machines: BTreeMap::from([
                ("m1", ("blue", vec![1; 20])),
                ("m2", ("red", vec![2; 300])),
                ("m3", ("blue", vec![3; 7])),
            ]),
            rows: BTreeMap::from([
                (b"k/a".to_vec(), b"1".to_vec()),
                (b"k/b".to_vec(), vec![0xff; 200]),
                (b"other".to_vec(), Vec::new()),
            ]),
        }
    }
}

fn held(rows: &BTreeMap<Vec<u8>, Vec<u8>>) -> Held {
    let bytes = rows.iter().map(|(key, value)| key.len() + value.len());
    Held {
        rows: rows.len() as u32,
        bytes: bytes.sum::<usize>() as u64,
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
        let machines = self.machines.iter();
        let machines = machines.filter(move |(id, _)| kind == Kind::Machine && **id > after);
        Box::new(machines.map(move |(id, (team, seen))| {
            label
                .is_none_or(|label| label == ("team", *team))
                .then(|| (String::from(*id), seen.clone()))
        }))
    }

    fn total(&self, key: &str, value: &str) -> Total {
        let teams = self.machines.values().map(|(team, _)| *team);
        let machines = teams.filter(|team| (key, value) == ("team", *team)).count() as u64;
        Total {
            machines,
            cpus: 2 * machines,
            memory: u64::MAX,
        }
    }

    fn row(&self, key: &[u8]) -> Option<&[u8]> {
        self.rows.get(key).map(Vec::as_slice)
    }

    fn rows<'a>(
        &'a self,
        from: Bound<&'a [u8]>,
    ) -> Box<dyn Iterator<Item = (&'a [u8], &'a [u8])> + 'a> {
        let rows = self.rows.range::<[u8], _>((from, Bound::Unbounded));
        Box::new(rows.map(|(key, value)| (key.as_slice(), value.as_slice())))
    }

    fn held(&self) -> Held {
        held(&self.rows)
    }
}

/// Where what a program says to virtax starts in its memory, which is four
/// pages long, and where it is answered.
const DATA: u32 = 0x4000;
const INTO: u32 = 0x8000;
const END: u32 = 4 << 16;

/// How many loops a program has in one another at most.
const DEEP: u64 = 4;

/// A program that is being made.
struct Program<'d> {
    dice: &'d mut Dice,
    /// What it says that virtax can read, by its place in the memory and its
    /// length: all of it, and of that the messages a hook can answer with.
    said: Vec<(u32, u32)>,
    answers: Vec<(u32, u32)>,
    /// How many loops are around what is made next.
    loops: u64,
}

impl Program<'_> {
    /// A number of 32 bits, `deep` steps from the last.
    fn number(&mut self, deep: u64) -> String {
        if deep == 0 {
            return match self.dice.roll(5) {
                0 => String::from("(local.get 0)"),
                1 => String::from("(local.get $a)"),
                2 => String::from("(global.get $kept)"),
                3 => {
                    let near = self.dice.one(&[0, 1, -1, 3, 8, 255]);
                    let edge = self.dice.one(&[
                        0,
                        1024,
                        DATA.cast_signed(),
                        INTO.cast_signed(),
                        1 << 16,
                        END.cast_signed(),
                        i32::MAX,
                        i32::MIN,
                    ]);
                    format!("(i32.const {})", edge.wrapping_add(near))
                }
                _ => format!("(i32.const {})", self.dice.roll(1 << 32) as u32),
            };
        }
        let deep = deep - 1;
        match self.dice.roll(12) {
            0..3 => {
                let does = self.dice.one(&[
                    "add", "sub", "mul", "and", "or", "xor", "shl", "shr_s", "shr_u", "rotl",
                    "rotr", "eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s",
                    "ge_u", "div_s", "div_u", "rem_s", "rem_u",
                ]);
                format!("(i32.{does} {} {})", self.number(deep), self.number(deep))
            }
            3 => {
                let does = self.dice.one(&["eqz", "clz", "ctz", "popcnt"]);
                format!("(i32.{does} {})", self.number(deep))
            }
            4 => {
                let reads = self
                    .dice
                    .one(&["load", "load8_s", "load8_u", "load16_s", "load16_u"]);
                format!("(i32.{reads} {})", self.place(deep))
            }
            5 => format!("(i32.wrap_i64 {})", self.long(deep)),
            6 => format!(
                "(select {} {} {})",
                self.number(deep),
                self.number(deep),
                self.number(deep)
            ),
            7 => format!(
                "(if (result i32) {} (then {} {}) (else {}))",
                self.number(deep),
                self.does(deep),
                self.number(deep),
                self.number(deep)
            ),
            8 => match self.dice.roll(4) {
                0 => String::from("(memory.size)"),
                1 => format!("(memory.grow {})", self.number(deep)),
                2 => format!("(call $deeper {})", self.few(300)),
                _ => format!(
                    "(call_indirect (type $asks) {} {})",
                    self.few(20),
                    self.few(4)
                ),
            },
            _ => self.asks(deep),
        }
    }

    /// A small number, mostly.
    fn few(&mut self, most: u64) -> String {
        match self.dice.rarely(8) {
            true => self.number(0),
            false => format!("(i32.const {})", self.dice.roll(most)),
        }
    }

    /// A number of 64 bits, `deep` steps from the last.
    fn long(&mut self, deep: u64) -> String {
        if deep == 0 {
            return match self.dice.roll(3) {
                0 => String::from("(local.get $long)"),
                1 => {
                    let edge = self.dice.one(&[0, 1, -1, i64::MAX, i64::MIN, 1 << 32]);
                    format!("(i64.const {edge})")
                }
                _ => format!("(i64.extend_i32_u {})", self.number(0)),
            };
        }
        let deep = deep - 1;
        match self.dice.roll(4) {
            0 => {
                let reads = self.dice.one(&["load", "load8_s", "load16_u", "load32_s"]);
                format!("(i64.{reads} {})", self.place(deep))
            }
            1 => format!("(i64.extend_i32_s {})", self.number(deep)),
            _ => {
                let does = self.dice.one(&[
                    "add", "sub", "mul", "and", "or", "xor", "shl", "shr_s", "shr_u", "rotl",
                    "div_s", "div_u", "rem_s", "rem_u",
                ]);
                format!("(i64.{does} {} {})", self.long(deep), self.long(deep))
            }
        }
    }

    /// Where something is read or written: in the memory, but for one time in
    /// many.
    fn place(&mut self, deep: u64) -> String {
        match self.dice.rarely(12) {
            true => {
                let further = self.dice.one(&[0, 1, 65_535, u32::MAX]);
                format!("offset={further} {}", self.number(deep))
            }
            false => format!("(i32.and {} (i32.const 0x3fff0))", self.number(deep)),
        }
    }

    /// A place and a length: of something virtax can read, but for one time in
    /// many.
    fn something(&mut self, deep: u64) -> String {
        if self.dice.rarely(12) {
            return format!("{} {}", self.number(deep), self.few(100));
        }
        let (at, length) = self.dice.one(&self.said);
        format!("(i32.const {at}) (i32.const {length})")
    }

    /// Where virtax answers, and the room there.
    fn room(&mut self, deep: u64) -> String {
        match self.dice.roll(12) {
            0 => format!("{} {}", self.number(deep), self.number(deep)),
            1 => format!("(i32.const {INTO}) (i32.const 0)"),
            2 => format!("(i32.const {}) (i32.const 400)", END - 4),
            _ => format!("(i32.const {INTO}) (i32.const 400)"),
        }
    }

    fn kind(&mut self) -> String {
        match self.dice.rarely(12) {
            true => self.number(0),
            // The first of them is the only one there is something of.
            false => format!("(i32.const {})", self.dice.one(&[1, 1, 1, 2, 3, 4, 5, 6])),
        }
    }

    /// Asks virtax something that is answered with a number.
    fn asks(&mut self, deep: u64) -> String {
        match self.dice.roll(8) {
            0 => format!(
                "(call $config_get {} {})",
                self.something(deep),
                self.room(deep)
            ),
            1 => format!(
                "(call $get {} {} {})",
                self.kind(),
                self.something(deep),
                self.room(deep)
            ),
            2 => format!(
                "(call $list {} {} {})",
                self.kind(),
                self.something(deep),
                self.room(deep)
            ),
            3 => format!(
                "(call $total {} {} {})",
                self.something(deep),
                self.something(deep),
                self.room(deep)
            ),
            4 => format!(
                "(call $kv_get {} {})",
                self.something(deep),
                self.room(deep)
            ),
            5 => format!(
                "(call $kv_scan {} {})",
                self.something(deep),
                self.room(deep)
            ),
            6 => format!(
                "(call $kv_put {} {})",
                self.something(deep),
                self.something(deep)
            ),
            _ => format!("(call $kv_delete {})", self.something(deep)),
        }
    }

    /// Something that leaves no number behind.
    fn does(&mut self, deep: u64) -> String {
        let less = deep.saturating_sub(1);
        match self.dice.roll(40) {
            0..8 => format!("(local.set $a {})", self.number(deep)),
            8..12 => format!("(local.set $long {})", self.long(deep)),
            12..15 => format!("(global.set $kept {})", self.number(deep)),
            15..20 => {
                let writes = self.dice.one(&["store", "store8", "store16"]);
                format!("(i32.{writes} {} {})", self.place(deep), self.number(deep))
            }
            20..22 => format!("(i64.store {} {})", self.place(deep), self.long(deep)),
            22..32 => format!("(drop {})", self.asks(deep)),
            32..35 => format!(
                "(call $log {} {})",
                match self.dice.rarely(12) {
                    true => self.number(0),
                    false => format!("(i32.const {})", 1 + self.dice.roll(3)),
                },
                self.something(deep)
            ),
            35 if self.dice.rarely(6) => String::from("(loop $on (br $on))"),
            36 if self.dice.rarely(3) => String::from("(unreachable)"),
            _ if self.loops < DEEP && deep > 0 => {
                let (at, times) = (self.loops, 1 + self.dice.roll(12));
                self.loops += 1;
                let (one, other) = (self.does(less), self.does(less));
                self.loops -= 1;
                format!(
                    "(local.set $n{at} (i32.const {times}))
                    (loop $on {one} {other}
                        (br_if $on (local.tee $n{at} (i32.sub (local.get $n{at}) (i32.const 1)))))"
                )
            }
            _ => String::from("(nop)"),
        }
    }

    /// What a hook does before it answers.
    fn body(&mut self) -> String {
        let locals = "(local $a i32) (local $long i64)
            (local $n0 i32) (local $n1 i32) (local $n2 i32) (local $n3 i32)";
        let does: Vec<String> = (0..self.dice.roll(6))
            .map(|_| {
                let deep = 1 + self.dice.roll(3);
                self.does(deep)
            })
            .collect();
        format!("{locals} {}", does.join("\n"))
    }

    /// The message a hook answers with.
    fn message(&mut self) -> String {
        if self.dice.rarely(8) {
            return self.long(2);
        }
        let (at, length) = self.dice.one(&self.answers);
        format!("(i64.const {})", packed(at, length))
    }
}

/// What a program can say to virtax, and of that what a hook can answer.
fn messages(dice: &mut Dice) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let label = |key: &str, value: &str| Label {
        key: String::from(key),
        value: String::from(value),
    };
    let refuses = |words: String| Verdict {
        refused: Some(words),
    };
    let words = ["set", "m1", "m2", "team", "blue", "k/", "k/a", "k/new"];
    let mut said: Vec<Vec<u8>> = words.map(|word| word.as_bytes().to_vec()).to_vec();
    said.extend([
        Vec::new(),
        vec![0xff; 3],
        vec![b'k'; limits::ROW_KEY + 1],
        Query {
            label: Some(label("team", "blue")),
            after: None,
            most: 1,
        }
        .encode_to_vec(),
        Query {
            label: None,
            after: Some(String::from("m1")),
            most: 0,
        }
        .encode_to_vec(),
        Scan {
            prefix: b"k/".to_vec(),
            after: Some(b"k/a".to_vec()),
            most: 2,
        }
        .encode_to_vec(),
        (0..40).map(|_| dice.roll(256) as u8).collect(),
    ]);
    let answer = Answer {
        rows: vec![Record {
            values: vec![Value {
                name: String::from("team"),
                value: String::from("a\u{7}b"),
            }],
        }],
        ..Answer::default()
    };
    let answers = vec![
        Vec::new(),
        refuses(String::from("no\nmore")).encode_to_vec(),
        refuses("w".repeat(limits::REFUSAL + 1)).encode_to_vec(),
        answer.encode_to_vec(),
        vec![0xff; 5],
    ];
    (said, answers)
}

/// A program made by `dice`: a plugin with every hook there is.
fn program(dice: &mut Dice) -> Vec<u8> {
    let (said, answers) = messages(dice);
    let (mut data, mut places) = (String::new(), Vec::new());
    let mut at = DATA;
    for message in said.iter().chain(&answers) {
        data.extend(message.iter().map(|byte| format!("\\{byte:02x}")));
        places.push((at, message.len() as u32));
        at += message.len() as u32;
    }
    let mut program = Program {
        dice,
        answers: places[said.len()..].to_vec(),
        said: places,
        loops: 0,
    };
    let room = match program.dice.rarely(12) {
        true => program.number(1),
        false => String::from("(i32.const 1024)"),
    };
    let place = program.body();
    let chosen = match program.dice.rarely(8) {
        true => program.number(2),
        false => format!("(i32.const {})", program.dice.one(&[-1, 0, 1, 2])),
    };
    let mut hooks = String::new();
    for hook in ["admit", "init", "call"] {
        let (body, message) = (program.body(), program.message());
        hooks += &format!(
            r#"(func (export "vx_{hook}") (param i32 i32) (result i64) {body} {message})"#
        );
    }
    let event = program.body();
    text(&format!(
        r#"(module
            (type $asks (func (param i32) (result i32)))
            (import "virtax" "config_get" (func $config_get (param i32 i32 i32 i32) (result i32)))
            (import "virtax" "get" (func $get (param i32 i32 i32 i32 i32) (result i32)))
            (import "virtax" "list" (func $list (param i32 i32 i32 i32 i32) (result i32)))
            (import "virtax" "total" (func $total (param i32 i32 i32 i32 i32 i32) (result i32)))
            (import "virtax" "kv_get" (func $kv_get (param i32 i32 i32 i32) (result i32)))
            (import "virtax" "kv_scan" (func $kv_scan (param i32 i32 i32 i32) (result i32)))
            (import "virtax" "kv_put" (func $kv_put (param i32 i32 i32 i32) (result i32)))
            (import "virtax" "kv_delete" (func $kv_delete (param i32 i32) (result i32)))
            (import "virtax" "log" (func $log (param i32 i32 i32)))
            (memory (export "memory") 4 4)
            (global $kept (mut i32) (i32.const 7))
            (table 3 funcref)
            (elem (i32.const 0) $deeper $nothing)
            (data (i32.const {DATA}) "{data}")
            (func $nothing)
            (func $deeper (param i32) (result i32)
                (if (result i32) (local.get 0)
                    (then (call $deeper (i32.sub (local.get 0) (i32.const 1))))
                    (else (i32.const 1))))
            (func (export "vx_alloc") (param i32) (result i32) (local $a i32) (local $long i64)
                {room})
            (func (export "vx_place") (param i32 i32) (result i32) {place} {chosen})
            (func (export "vx_event") (param i32 i32) {event})
            {hooks}
            {})"#,
        manifest_with_calls(r#"\"place\",\"init\",\"admit\",\"event\",\"call\""#)
    ))
}

/// What came of one hook, whatever it answers.
#[derive(Debug, PartialEq)]
struct Came {
    of: &'static str,
    /// The fuel it had, and what it used.
    most: u64,
    fuel: u64,
    answer: Result<String, Failure>,
    wrote: Wrote,
}

impl Came {
    #[track_caller]
    fn of<T: std::fmt::Debug>(
        of: &'static str,
        most: u64,
        ran: Result<Ran<T>, Broken>,
    ) -> (Self, Wrote) {
        let ran = ran.unwrap_or_else(|broken| panic!("{of}: {broken}"));
        let came = Self {
            of,
            most,
            fuel: ran.fuel,
            answer: ran.answer.map(|answer| format!("{answer:?}")),
            wrote: ran.wrote.clone(),
        };
        (came, ran.wrote)
    }

    /// Holds what is so of every call, whatever the plugin does.
    fn holds(&self, has: &Has) {
        let Self {
            of,
            most,
            fuel,
            answer,
            wrote,
        } = self;
        assert!(fuel <= most, "{of} used {fuel} of {most}");
        assert_eq!(
            *answer == Err(Failure::Fuel),
            fuel == most,
            "{of}: {answer:?} with {fuel} of {most}"
        );
        if answer.is_err() {
            assert_eq!(*wrote, Wrote::default(), "{of} failed, and wrote");
            return;
        }
        if ["place", "look"].contains(of) {
            assert!(wrote.rows.is_empty(), "{of} may not write");
        }
        // The rows are counted as they change: here they are all counted.
        let mut rows = has.rows.clone();
        for (key, value) in &wrote.rows {
            match value {
                Some(value) => rows.insert(key.clone(), value.clone()),
                None => rows.remove(key),
            };
        }
        assert_eq!(wrote.held, held(&rows), "{of}");
        assert!(
            rows.keys()
                .all(|key| (1..=limits::ROW_KEY).contains(&key.len()))
        );
        assert!(rows.values().all(|value| value.len() <= limits::ROW_VALUE));
        assert!(rows.len() <= limits::ROWS as usize && held(&rows).bytes <= limits::ROW_BYTES);
    }
}

/// Asks `plugin` everything a plugin can be asked.
#[track_caller]
fn asked(plugin: &Plugin, has: &Has) -> Vec<Came> {
    const INPUT: &[u8] = &[b'i'; 100];
    let (event, wrote) = Came::of("event", fuel::EVENT, plugin.event(INPUT, None, has));
    let more = plugin.event(INPUT, Some(wrote), has);
    let write = plugin.call(CallKind::Command, INPUT, has);
    let mut came = vec![
        Came::of("place", fuel::PLACE, plugin.place(INPUT, 3, has)).0,
        Came::of("init", fuel::INIT, plugin.init(INPUT, has)).0,
        Came::of("admit", fuel::ADMIT, plugin.admit(INPUT, has)).0,
        event,
        Came::of("event, on", fuel::EVENT, more).0,
        Came::of("write", fuel::COMMAND, write).0,
    ];
    // A query does the same with ten times the fuel. One that would never end
    // is not worth the wait.
    if came.iter().all(|came| came.answer != Err(Failure::Fuel)) {
        let look = plugin.call(CallKind::Query, INPUT, has);
        came.push(Came::of("look", fuel::QUERY, look).0);
    }
    came
}

/// What comes of `module`, when it is a plugin: the same when it is asked
/// again, and when it is compiled anew.
fn tried(seed: u64, module: &[u8], has: &Has) -> Option<Vec<Came>> {
    let plugin = |module| match Plugin::new(module) {
        Ok(plugin) => Some(plugin),
        Err(Unfit::Refused(why)) => {
            assert!(!why.is_empty(), "program {seed}");
            None
        }
        Err(Unfit::Broken(broken)) => panic!("program {seed}: {broken}"),
    };
    let first = plugin(module)?;
    let came = asked(&first, has);
    for came in &came {
        came.holds(has);
    }
    assert_eq!(asked(&first, has), came, "program {seed}, the second time");
    let again = plugin(module).expect("it was one");
    assert_eq!(asked(&again, has), came, "program {seed}, compiled anew");
    Some(came)
}

#[test]
fn what_a_program_made_of_dice_does_is_its_own() {
    let has = Has::some();
    let came = of_each(|seed| {
        let module = program(&mut Dice::of(seed));
        tried(seed, &module, &has).unwrap_or_else(|| {
            panic!("program {seed} is no plugin: {:?}", Plugin::new(&module));
        })
    });
    let answers: Vec<_> = came.iter().flatten().map(|came| &came.answer).collect();
    let failures: BTreeSet<String> = answers
        .iter()
        .filter_map(|answer| answer.as_ref().err())
        .map(ToString::to_string)
        .collect();
    // Were nearly all to fail, or all in one way, little would be tried.
    let answered = answers.iter().filter(|answer| answer.is_ok()).count();
    assert!(3 * answered > answers.len(), "{answered} answered");
    let every = [
        Failure::Fuel,
        Failure::Stopped,
        Failure::Memory,
        Failure::Table,
        Failure::DividedByZero,
        Failure::Overflow,
        Failure::TooDeep,
        Failure::NoRoom,
        Failure::Answer,
        Failure::TooLong,
        Failure::Misused,
    ];
    let every: BTreeSet<String> = every.iter().map(ToString::to_string).collect();
    assert_eq!(failures, every, "they fail in every way there is");
}

#[test]
fn a_program_whose_bytes_are_changed_is_a_plugin_or_refused() {
    let has = Has::some();
    let plugins = of_each(|seed| {
        // Other programs than the test above has.
        let mut dice = Dice::of(seed + (1 << 40));
        let mut module = program(&mut dice);
        for _ in 0..=dice.roll(3) {
            let at = dice.roll(module.len() as u64) as usize;
            let byte = dice.roll(256) as u8;
            match dice.roll(6) {
                0 => module.insert(at, byte),
                1 => drop(module.remove(at)),
                2 => module.truncate(at.max(8)),
                3 => module[at] ^= 1 << dice.roll(8),
                _ => module[at] = byte,
            }
        }
        tried(seed, &module, &has).is_some()
    });
    let plugins = plugins.into_iter().filter(|plugin| *plugin).count() as u64;
    assert!(10 * plugins > programs(), "{plugins} are plugins still");
    assert!(10 * plugins < 9 * programs(), "{plugins} are plugins still");
}
