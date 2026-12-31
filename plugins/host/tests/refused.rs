//! What is no plugin is refused when it is installed, in words for its
//! author: never taken in and found out later, and never a panic.

mod written;

use lockstep_host::Unfit;
use written::{Written, manifest, manifest_with_calls, refused, text};

/// Holds that `module` is refused in words that hold `words`.
#[track_caller]
fn says(module: &Written, words: &str) {
    let why = module.refused();
    assert!(why.contains(words), "{words:?} is not in {why:?}");
}

#[test]
fn the_plain_module_is_a_plugin() {
    let plugin = Written::default().plugin();
    assert_eq!(plugin.manifest().name, "tried");
}

#[test]
fn what_is_no_module_is_refused() {
    for bytes in [&b""[..], b"\0", b"(module)", b"\x7fELF and so on"] {
        assert_eq!(refused(bytes), "it is no WebAssembly module");
    }
    let component = b"\0asm\x0d\0\x01\0";
    for bytes in [&b"\0asm"[..], b"\0asm\x02\0\0\0", component] {
        let why = refused(bytes);
        assert!(why.contains("the target wasm32v1-none"), "{why}");
    }
    let whole = Written::default().module();
    for length in 0..whole.len() {
        // Cut anywhere it is refused or, cut between two sections, is a
        // module that lacks something: never a panic, never the node's fault.
        match lockstep_host::Plugin::new(&whole[..length]) {
            Err(Unfit::Refused(_)) => {}
            other => panic!("cut at {length} it is {other:?}"),
        }
    }
}

#[test]
fn a_module_past_its_size_is_refused_unread() {
    let mut long = Written::default().module();
    long.resize(lockstep_host::limits::MODULE + 1, 0);
    assert!(refused(&long).contains("a module may have 1048576"));
}

/// What comes after a function's end is no part of it, however well formed: it
/// is refused before the engine translates it, which panics at some of it.
#[test]
fn code_after_the_end_of_a_function_is_refused() {
    const END: u8 = 0x0b;
    let (block, turns, call) = ([0x02, 0x40, END], [0x03, 0x40, END], [0x10, 0]);
    for after in [
        &[0x01][..],
        &[END],
        &block,
        &turns,
        &call,
        &[call, call].concat(),
        &[turns, block, turns].concat(),
    ] {
        // One function, of the one type, which takes nothing and gives
        // nothing: it has no local variables, and ends at once.
        let function = [&[0, END], after].concat();
        let length = u8::try_from(function.len()).expect("it is short");
        let module = [
            &b"\0asm\x01\0\0\0"[..],
            &[1, 4, 1, 0x60, 0, 0],
            &[3, 2, 1, 0],
            &[10, length + 2, 1, length],
            &function,
        ]
        .concat();
        let why = refused(&module);
        assert!(
            why.contains("operators remaining after end of function"),
            "{after:x?}: {why}"
        );
    }
}

/// Everything WebAssembly has beside its first version and globals that
/// change is off: each is one more thing two nodes could differ in.
#[test]
fn what_the_engine_offers_beside_the_first_version_is_refused() {
    let place = |body: &str| Written::place(&format!("{body} i32.const -1"));
    let more = |more: &str| Written {
        more: String::from(more),
        ..Written::default()
    };
    for (what, module) in [
        ("f32", place("(drop (f32.add (f32.const 1) (f32.const 2)))")),
        ("f64", place("(drop (f64.const 1))")),
        ("f64 load", place("(drop (f64.load (i32.const 0)))")),
        ("a float in a type", more("(func (param f32))")),
        ("a float in a local", more("(func (local f64))")),
        ("a float in a global", more("(global f32 (f32.const 0))")),
        (
            "sign extension",
            place("(drop (i32.extend8_s (i32.const 1)))"),
        ),
        (
            "a float cut to fit",
            place("(drop (i32.trunc_sat_f32_s (f32.const 1)))"),
        ),
        (
            "bulk memory",
            place("(memory.copy (i32.const 0) (i32.const 1) (i32.const 1))"),
        ),
        (
            "bulk fill",
            place("(memory.fill (i32.const 0) (i32.const 1) (i32.const 1))"),
        ),
        (
            "many values",
            more("(func (result i32 i32) i32.const 1 i32.const 2)"),
        ),
        ("references", more("(func (param externref))")),
        ("tail calls", more("(func $again return_call $again)")),
        ("vectors", place("(drop (v128.const i64x2 1 2))")),
        ("threads", place("(drop (i32.atomic.load (i32.const 0)))")),
        ("a second memory", more("(memory 1 1)")),
        (
            "a reckoned constant",
            more("(global i32 (i32.add (i32.const 1) (i32.const 2)))"),
        ),
        (
            "wide numbers",
            place("(drop (drop (i64.mul_wide_u (i64.const 1) (i64.const 2))))"),
        ),
        ("a start function", more("(func $start) (start $start)")),
    ] {
        let why = module.refused();
        assert!(
            why.contains("no module this cluster can run"),
            "{what}: {why}"
        );
    }
    let wide = Written {
        memory: r#"(memory (export "memory") i64 1 1)"#,
        ..Written::default()
    };
    says(&wide, "no module this cluster can run");
    let shared = Written {
        memory: r#"(memory (export "memory") 1 1 shared)"#,
        ..Written::default()
    };
    says(&shared, "no module this cluster can run");
}

#[test]
fn a_memory_has_one_size_and_a_bounded_one() {
    let memory = |memory: &'static str| Written {
        memory,
        ..Written::default()
    };
    says(
        &memory(r#"(memory (export "memory") 1 2)"#),
        "from 1 pages to 2",
    );
    says(&memory(r#"(memory (export "memory") 1)"#), "to no bound");
    says(
        &memory(r#"(memory (export "memory") 65 65)"#),
        "may have 64",
    );
    says(&memory(r#"(memory 1 1)"#), "exports no memory");
    says(
        &memory(r#"(memory (export "mem") 1 1)"#),
        "exports no memory",
    );
    says(
        &memory(r#"(memory 1 1) (global (export "memory") i32 (i32.const 0))"#),
        "exports no memory",
    );
    let _ = memory(r#"(memory (export "memory") 64 64)"#).plugin();
}

#[test]
fn a_module_imports_what_virtax_has_and_nothing_else() {
    let imports = |imports: &'static str| Written {
        imports,
        ..Written::default()
    };
    says(
        &imports(r#"(import "virtax" "clock" (func (result i64)))"#),
        "virtax.clock, which virtax does not have",
    );
    says(
        &imports(
            r#"(import "wasi_snapshot_preview1" "random_get" (func (param i32 i32) (result i32)))"#,
        ),
        "wasi_snapshot_preview1.random_get",
    );
    says(
        &imports(r#"(import "env" "config_get" (func (param i32 i32 i32 i32) (result i32)))"#),
        "env.config_get",
    );
    says(
        &imports(r#"(import "virtax" "config_get" (func (param i32) (result i32)))"#),
        "as something else than it is",
    );
    says(
        &imports(r#"(import "virtax" "config_get" (global i32))"#),
        "as something else than it is",
    );
    let imported = Written {
        memory: r#"(import "virtax" "memory" (memory 1 1)) (export "memory" (memory 0))"#,
        ..Written::default()
    };
    says(&imported, "virtax.memory, which virtax does not have");
    let _ =
        imports(r#"(import "virtax" "config_get" (func (param i32 i32 i32 i32) (result i32)))"#)
            .plugin();
}

#[test]
fn a_module_says_what_it_is_once() {
    let says_of_itself = |manifest: String| Written {
        manifest,
        ..Written::default()
    };
    says(&says_of_itself(String::new()), "no section virtax.plugin");
    let twice = manifest(r#"\"place\""#).repeat(2);
    says(&says_of_itself(twice), "more than one section");
    for broken in ["", "{", "[]", "null", "{\\\"abi\\\":1}", "\\ff\\fe"] {
        let section = format!(r#"(@custom "virtax.plugin" "{broken}")"#);
        says(&says_of_itself(section), "its manifest cannot be used");
    }
}

#[test]
fn a_module_exports_the_hooks_it_names_and_no_other() {
    let alloc = |alloc: &'static str| Written {
        alloc,
        ..Written::default()
    };
    says(&alloc(""), "does not export vx_alloc");
    says(
        &alloc(r#"(func (export "vx_alloc") (result i32) i32.const 0)"#),
        "exports vx_alloc as something else",
    );
    says(
        &alloc(r#"(global (export "vx_alloc") i32 (i32.const 0))"#),
        "exports vx_alloc as something else",
    );
    let forgot = Written {
        more: String::from(
            r#"(func (export "vx_admit") (param i32 i32) (result i64) i64.const 0)"#,
        ),
        ..Written::default()
    };
    says(
        &forgot,
        "exports vx_admit, and its manifest names no such hook",
    );
    let named = |hooks: &str| Written {
        manifest: manifest(hooks),
        ..Written::default()
    };
    says(&named(r#"\"evnet\""#), "unknown variant `evnet`");
    says(&named(r#"\"place\",\"call\""#), "names calls exactly when");
    let answers = "(result i64) i64.const 0";
    for (hook, answers) in [
        ("init", answers),
        ("admit", answers),
        ("event", ""),
        ("call", answers),
    ] {
        let hooks = format!(r#"\"place\",\"{hook}\""#);
        let named = Written {
            manifest: match hook {
                "call" => manifest_with_calls(&hooks),
                _ => manifest(&hooks),
            },
            ..Written::default()
        };
        says(&named, &format!("does not export vx_{hook}"));
        let answers_short = Written {
            more: format!(
                r#"(func (export "vx_{hook}") (param i32 i32) (result i32) i32.const 0)"#
            ),
            ..named
        };
        says(
            &answers_short,
            &format!("exports vx_{hook} as something else than it is"),
        );
        let whole = Written {
            more: format!(r#"(func (export "vx_{hook}") (param i32 i32) {answers})"#),
            ..answers_short
        };
        let _ = whole.plugin();
    }
    let no_place = text(&format!(
        r#"(module (memory (export "memory") 1 1)
            (func (export "vx_alloc") (param i32) (result i32) i32.const 8) {})"#,
        manifest(r#"\"place\""#)
    ));
    assert!(refused(&no_place).contains("does not export vx_place"));
    // What is not one of virtax's names is the module's own business.
    let _ = Written {
        more: String::from(
            r#"(func (export "helper")) (global (export "__heap_base") i32 (i32.const 9))"#,
        ),
        ..Written::default()
    }
    .plugin();
}

/// What a node does for a module beside its fuel, when it compiles it and
/// before every call, is little.
#[test]
fn a_module_that_has_a_node_work_beside_its_fuel_is_refused() {
    let imports = |many: usize| Written {
        imports: r#"(import "virtax" "log" (func (param i32 i32 i32)))"#
            .repeat(many)
            .leak(),
        ..Written::default()
    };
    says(
        &imports(101),
        "it has 101 imports, and a module may have 100",
    );
    let _ = imports(100).plugin();
    let more = |more: String| Written {
        more,
        ..Written::default()
    };
    // Three are exported already: its memory, and two functions.
    let exports = |many: usize| {
        let one = |at| format!(r#"(export "e{at}" (memory 0))"#);
        more((3..many).map(one).collect())
    };
    says(
        &exports(101),
        "it has 101 exports, and a module may have 100",
    );
    let _ = exports(100).plugin();
    // The same hundred entries of a table, again and again.
    let entries = |times: usize| {
        let hundred = format!("(elem (i32.const 0) {})", "$f ".repeat(100));
        more(format!(
            "(table 100 100 funcref) (func $f) {}",
            hundred.repeat(times)
        ))
    };
    says(
        &entries(101),
        "it has 10100 entries for its table, and a module may have 10000",
    );
    let _ = entries(100).plugin();
    let locals = |functions: usize| {
        let function = format!("(func (local {}))", "i32 ".repeat(25_000));
        more(function.repeat(functions))
    };
    says(
        &locals(41),
        "it has 1025000 local variables, and a module may have 1000000",
    );
    let _ = locals(40).plugin();
}

/// A module that is well formed and could never be started is found when it
/// is installed: by every node, and before anybody waits for its answer.
#[test]
fn a_module_that_cannot_be_started_is_refused() {
    let more = |more: &str| Written {
        more: String::from(more),
        ..Written::default()
    };
    says(
        &more(r#"(data (i32.const 131070) "past the end")"#),
        "cannot be started",
    );
    says(
        &more("(table 1 1 funcref) (func $f) (elem (i32.const 1) $f)"),
        "cannot be started",
    );
    says(&more("(table 10001 10001 funcref)"), "cannot be started");
    let _ = more("(table 10000 10000 funcref)").plugin();
}
