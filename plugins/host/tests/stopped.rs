//! A plugin that misbehaves is stopped, and what stopped it is the same every
//! time: a failure in our own words, and the same fuel.

mod written;

use lockstep_host::limits::{fuel, price};
use lockstep_host::{Failure, Placed, Plugin, Ran, compiled, digest, forget};
use written::{Settings, Written, asked, asked_with};

/// Asks `written` twice and once more after it is compiled anew, and holds
/// that all three come to the same.
#[track_caller]
fn every_time(written: &Written) -> Ran<Placed> {
    let plugin = written.plugin();
    let first = asked(&plugin);
    assert_eq!(asked(&plugin), first, "the second call");
    assert_eq!(asked(&written.plugin()), first, "compiled anew");
    first
}

#[track_caller]
fn stops(place: &str, failure: Failure) {
    assert_eq!(
        every_time(&Written::place(place)).answer,
        Err(failure),
        "{place}"
    );
}

#[test]
fn an_answer_is_a_position_or_none() {
    let answers = |answer: i32| every_time(&Written::place(&format!("i32.const {answer}"))).answer;
    assert_eq!(answers(0), Ok(Placed::On(0)));
    assert_eq!(answers(2), Ok(Placed::On(2)));
    assert_eq!(answers(-1), Ok(Placed::NoOpinion));
    for wrong in [3, 4, i32::MAX, -2, i32::MIN] {
        assert_eq!(answers(wrong), Err(Failure::Answer), "{wrong}");
    }
}

#[test]
fn what_stops_a_plugin_is_told_in_our_own_words() {
    stops("unreachable", Failure::Stopped);
    stops(
        "(drop (i32.load (i32.const 131072))) i32.const 0",
        Failure::Memory,
    );
    stops(
        "(drop (i32.load (i32.const -1))) i32.const 0",
        Failure::Memory,
    );
    stops(
        "(i32.store (i32.const 131069) (i32.const 1)) i32.const 0",
        Failure::Memory,
    );
    stops(
        "(i32.div_u (local.get 0) (i32.const 0))",
        Failure::DividedByZero,
    );
    stops(
        "(i32.rem_s (local.get 0) (i32.const 0))",
        Failure::DividedByZero,
    );
    stops(
        "(i32.div_s (i32.sub (i32.const -2147483647) (i32.const 1)) (i32.const -1))",
        Failure::Overflow,
    );
}

#[test]
fn a_call_through_the_table_that_is_not_there_stops_it() {
    let through = |entry: u32| Written {
        place: format!("(call_indirect (type $asked) (i32.const {entry}))"),
        more: String::from(
            "(type $asked (func (result i32)))
             (table 3 3 funcref) (func $other (result i64) i64.const 1)
             (func $right (result i32) i32.const 1)
             (elem (i32.const 0) $other $right)",
        ),
        ..Written::default()
    };
    assert_eq!(every_time(&through(1)).answer, Ok(Placed::On(1)));
    assert_eq!(
        every_time(&through(0)).answer,
        Err(Failure::Table),
        "another type"
    );
    assert_eq!(
        every_time(&through(2)).answer,
        Err(Failure::Table),
        "nothing there"
    );
    assert_eq!(
        every_time(&through(3)).answer,
        Err(Failure::Table),
        "past its end"
    );
}

#[test]
fn a_loop_without_end_uses_all_its_fuel_and_no_more() {
    let ran = every_time(&Written::place("(loop $again (br $again)) unreachable"));
    assert_eq!(ran.answer, Err(Failure::Fuel));
    assert_eq!(ran.fuel, fuel::PLACE);
}

/// A thread that comes to the end of its stack takes the whole program with
/// it, here and on every other node, so how long a plugin runs must not show
/// on the stack. Whether it does is up to how the engine is built (see this
/// crate's manifest): these tests run in an optimised build as well.
#[test]
fn a_plugin_takes_no_more_of_the_stack_the_longer_it_runs() {
    let runs = || {
        let written = Written {
            place: String::from(
                "(loop $again
                    (i32.store (i32.const 64) (i32.add (i32.load (i32.const 64)) (i32.const 1)))
                    (if (i32.and (call $next (local.get 0)) (i32.const 1))
                        (then (local.set 0 (i32.const 2)))
                        (else (local.set 1 (i32.div_u (local.get 1) (i32.const 3)))))
                    (br $again))
                 unreachable",
            ),
            more: String::from(
                "(func $next (param i32) (result i32) (i32.add (local.get 0) (i32.const 1)))",
            ),
            ..Written::default()
        };
        asked(&written.plugin())
    };
    let small = std::thread::Builder::new().stack_size(512 << 10);
    let ran = small.spawn(runs).expect("a thread").join();
    assert_eq!(ran.expect("it ends").answer, Err(Failure::Fuel));
}

/// How deep calls go is bounded twice, by their count and by the stack their
/// frames take, and each bound stops a plugin at one and the same call.
#[test]
fn calls_go_as_deep_as_their_count_and_their_stack_allow() {
    let deep = |calls: u32, locals: &str| {
        every_time(&Written {
            place: format!("(call $deeper (i32.const {calls}))"),
            more: format!(
                "(func $deeper (param i32) (result i32) {locals}
                    (if (result i32) (local.get 0)
                        (then (call $deeper (i32.sub (local.get 0) (i32.const 1))))
                        (else (i32.const 0))))"
            ),
            ..Written::default()
        })
        .answer
    };
    assert_eq!(deep(250, ""), Ok(Placed::On(0)));
    assert_eq!(deep(260, ""), Err(Failure::TooDeep));
    assert_eq!(deep(u32::MAX, ""), Err(Failure::TooDeep), "without end");
    // A frame of some 8 KiB: about 32 of them are all the stack there is.
    let large = "(local i64)".repeat(1000);
    assert_eq!(deep(28, &large), Ok(Placed::On(0)));
    assert_eq!(deep(34, &large), Err(Failure::TooDeep));
}

/// Asking for more memory fails alike everywhere, since no module may have
/// more than it began with; a node's own memory is never asked.
#[test]
fn asking_for_more_memory_fails_the_same_way_everywhere() {
    let grown = |pages: i32| {
        every_time(&Written::place(&format!(
            "(memory.grow (i32.const {pages}))"
        )))
    };
    assert_eq!(grown(1).answer, Ok(Placed::NoOpinion), "it answers -1");
    assert_eq!(grown(-1).answer, Ok(Placed::NoOpinion));
    assert_eq!(grown(0).answer, Ok(Placed::On(2)), "the two pages it has");
}

#[test]
fn a_plugin_without_room_for_its_input_is_stopped() {
    let alloc = |alloc: &'static str| {
        every_time(&Written {
            alloc,
            ..Written::default()
        })
        .answer
    };
    let gives = |at: &str| -> &'static str {
        String::leak(format!(
            r#"(func (export "vx_alloc") (param i32) (result i32) i32.const {at})"#
        ))
    };
    assert_eq!(alloc(gives("0")), Err(Failure::NoRoom), "none");
    assert_eq!(alloc(gives("-1")), Err(Failure::NoRoom), "outside");
    assert_eq!(
        alloc(gives("131065")),
        Err(Failure::NoRoom),
        "one byte short"
    );
    assert_eq!(alloc(gives("131064")), Ok(Placed::NoOpinion), "just enough");
    assert_eq!(
        alloc(r#"(func (export "vx_alloc") (param i32) (result i32) unreachable)"#),
        Err(Failure::Stopped)
    );
}

/// The input is where the plugin said, whole: the module reads a byte of it.
#[test]
fn the_input_is_handed_over_as_it_is() {
    let last = every_time(&Written::place(
        "(i32.sub (i32.load8_u (i32.sub (i32.add (local.get 0) (local.get 1)) (i32.const 1)))
                  (i32.const 114))",
    ));
    assert_eq!(last.answer, Ok(Placed::On(2)), "'t' is 116");
}

/// Every call starts from a memory and from globals nobody has written.
#[test]
fn nothing_is_left_of_the_call_before() {
    let counts = Written {
        place: String::from(
            "(global.set $calls (i32.add (global.get $calls) (i32.const 1)))
             (i32.store (i32.const 64) (i32.add (i32.load (i32.const 64)) (i32.const 1)))
             (i32.sub (i32.mul (global.get $calls) (i32.load (i32.const 64))) (i32.const 1))",
        ),
        more: String::from("(global $calls (mut i32) (i32.const 0))"),
        ..Written::default()
    };
    let plugin = counts.plugin();
    for call in 0..5 {
        assert_eq!(asked(&plugin).answer, Ok(Placed::On(0)), "call {call}");
    }
}

const IMPORT: &str =
    r#"(import "virtax" "config_get" (func $get (param i32 i32 i32 i32) (result i32)))"#;

/// A plugin that asks for the setting `full_at` as `call` says.
fn asks(call: &str) -> Written {
    Written {
        imports: IMPORT,
        place: String::from(call),
        more: String::from(r#"(data (i32.const 8) "full_at\ff")"#),
        ..Written::default()
    }
}

#[test]
fn a_setting_is_read_with_its_whole_length() {
    let settings = Settings::of(&[("full_at", "85"), ("empty", "")]);
    let answer = |call: &str| asked_with(&asks(call).plugin(), &settings).answer;
    // Its length, however little room there is; nothing is written then.
    let length = "(call $get (i32.const 8) (i32.const 7) (i32.const 100) (i32.const 0))";
    assert_eq!(answer(length), Ok(Placed::On(2)));
    let untouched = "(drop (call $get (i32.const 8) (i32.const 7) (i32.const 100) (i32.const 1)))
         (i32.load (i32.const 100))";
    assert_eq!(answer(untouched), Ok(Placed::On(0)));
    // With room enough it is there: "85" is 0x3538, little-endian.
    let written = "(drop (call $get (i32.const 8) (i32.const 7) (i32.const 100) (i32.const 2)))
         (i32.sub (i32.load16_u (i32.const 100)) (i32.const 13623))";
    assert_eq!(answer(written), Ok(Placed::On(1)));
    // One that is not set is none, and so is a key that is no text.
    let unset = "(call $get (i32.const 8) (i32.const 6) (i32.const 100) (i32.const 9))";
    assert_eq!(answer(unset), Ok(Placed::NoOpinion));
    let no_text = "(call $get (i32.const 8) (i32.const 8) (i32.const 100) (i32.const 9))";
    assert_eq!(answer(no_text), Ok(Placed::NoOpinion));
}

#[test]
fn a_pointer_that_is_none_stops_the_plugin_and_not_the_node() {
    let settings = Settings::of(&[("full_at", "85")]);
    for (what, call) in [
        (
            "a key past the end",
            "(call $get (i32.const 131070) (i32.const 7) (i32.const 100) (i32.const 9))",
        ),
        (
            "a key at a negative place",
            "(call $get (i32.const -4) (i32.const 7) (i32.const 100) (i32.const 9))",
        ),
        (
            "room past the end",
            "(call $get (i32.const 8) (i32.const 7) (i32.const 131071) (i32.const 9))",
        ),
        (
            "room at a negative place",
            "(call $get (i32.const 8) (i32.const 7) (i32.const -1) (i32.const 9))",
        ),
    ] {
        let ran = asked_with(&asks(call).plugin(), &settings);
        assert_eq!(ran.answer, Err(Failure::Memory), "{what}");
    }
    // A key of 4 GiB costs more than there is before any of it is read.
    let endless = "(call $get (i32.const 0) (i32.const -1) (i32.const 0) (i32.const 0))";
    let ran = asked_with(&asks(endless).plugin(), &settings);
    assert_eq!((ran.answer, ran.fuel), (Err(Failure::Fuel), fuel::PLACE));
}

/// What the host does for a plugin has its price, in the same fuel.
#[test]
fn asking_the_host_costs_fuel() {
    let settings = Settings::of(&[("full_at", &"8".repeat(1000))]);
    let used = |calls: usize, room: u32| {
        let call = format!(
            "(drop (call $get (i32.const 8) (i32.const 7) (i32.const 100) (i32.const {room})))"
        );
        let ran = asked_with(
            &asks(&format!("{} i32.const 0", call.repeat(calls))).plugin(),
            &settings,
        );
        assert_eq!(ran.answer, Ok(Placed::On(0)));
        ran.fuel
    };
    let one = used(2, 0) - used(1, 0);
    assert_eq!(used(9, 0) - used(8, 0), one, "every call the same");
    let asked = price::CALL + (7 + 1000) * price::BYTE;
    assert!((asked..asked + 20).contains(&one), "{one}");
    assert_eq!(used(1, 1000), used(1, 0), "with room for it or without");
}

/// The fuel of one module, held to a number. A node that counts otherwise
/// stops a plugin at another place than its neighbours, so whatever changes
/// this number (the engine, its setup, a price) changes the rules.
#[test]
fn fuel_is_counted_as_it_always_was() {
    let sums = Written {
        place: String::from(
            "(local $at i32) (local $sum i32)
             (loop $next
                (local.set $sum (i32.add (local.get $sum) (i32.load8_u (i32.add (local.get 0) (local.get $at)))))
                (local.set $at (i32.add (local.get $at) (i32.const 1)))
                (br_if $next (i32.lt_u (local.get $at) (local.get 1))))
             (i32.rem_u (local.get $sum) (i32.const 3))",
        ),
        ..Written::default()
    };
    let ran = every_time(&sums);
    assert_eq!((ran.answer, ran.fuel), (Ok(Placed::On(1)), 135));
}

#[test]
fn a_compiled_module_is_kept_until_it_is_forgotten() {
    let module = Written::place("i32.const 1").module();
    let digest = digest(&module);
    let first = compiled(&digest, &module).expect("a plugin");
    let again = compiled(&digest, b"not looked at while it is kept").expect("the one kept");
    assert!(std::sync::Arc::ptr_eq(&first, &again));
    forget();
    let anew = compiled(&digest, &module).expect("a plugin");
    assert!(!std::sync::Arc::ptr_eq(&first, &anew));
    assert_eq!(asked(&anew), asked(&first));
}

/// A plugin can be asked by many threads at once: a node that applies while
/// it looks ahead does so.
#[test]
fn threads_do_not_meet_in_a_plugin() {
    let plugin: Plugin = Written::place("(i32.rem_u (local.get 1) (i32.const 3))").plugin();
    let first = asked(&plugin);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..200 {
                    assert_eq!(asked(&plugin), first);
                }
            });
        }
    });
}
