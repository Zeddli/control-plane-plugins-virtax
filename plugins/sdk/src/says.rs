//! What a plugin says of itself: the manifest [`plugin!`](crate::plugin)
//! writes into the module as it is compiled.

/// Declares a plugin: what it is called, the hooks it is asked at, each a
/// function of that name in the same module, the settings it reads, and what
/// it can be called for, each a function of that name too.
///
/// ```
/// # use lockstep_plugin::prelude::*;
/// plugin! {
///     name: "meter",
///     about: "Adds up the memory and the processors each team uses",
///     hooks: { init, event },
///     settings: { "label": "The label that names a machine's team" },
///     calls: {
///         query usage: "What each team used",
///         command forget: "Deletes what is older than a day",
///     },
/// }
/// # fn init(_: &Init, _: &Cluster) -> Verdict { Verdict::Allow }
/// # fn event(_: &Events, _: &Cluster) {}
/// # fn usage(_: &Call, _: &Cluster) -> Result<Answer, String> { Ok(Answer::new()) }
/// # fn forget(_: &Call, _: &Cluster) -> Result<Answer, String> { Ok(Answer::new()) }
/// # fn main() {}
/// ```
///
/// Its version is that of its package. The words stand in JSON as they are
/// written, so they hold no quotes, backslashes or line breaks.
#[macro_export]
macro_rules! plugin {
    (
        name: $name:literal,
        about: $about:literal,
        hooks: { $($hook:ident),* $(,)? }
        $(, settings: { $($key:literal : $said:literal),+ $(,)? })?
        $(, calls: { $($kind:ident $call:ident : $does:literal),+ $(,)? })?
        $(,)?
    ) => {
        const _: () = {
            $crate::made::plain($name);
            $crate::made::plain($about);
            $($(
                $crate::made::plain($key);
                $crate::made::plain($said);
            )+)?
            $($(
                $crate::made::plain($does);
            )+)?
            assert!($crate::made::ABI == 1, "the manifest below is of abi 1");
        };

        /// What the plugin says of itself, as virtax reads it.
        pub const MANIFEST: &str = concat!(
            "{\"abi\":1,\"name\":\"", $name,
            "\",\"version\":\"", env!("CARGO_PKG_VERSION"),
            "\",\"about\":\"", $about,
            "\",\"hooks\":[",
            $crate::listed!(
                $(concat!("\"", stringify!($hook), "\""),)*
                $($crate::once!("\"call\"", $($call)+),)?
            ),
            "],\"settings\":[",
            $crate::listed!(
                $($(concat!("{\"key\":\"", $key, "\",\"about\":\"", $said, "\"}"),)+)?
            ),
            "],\"calls\":[",
            $crate::listed!(
                $($(concat!(
                    "{\"name\":\"", stringify!($call),
                    "\",\"kind\":\"", $crate::kind!($kind),
                    "\",\"about\":\"", $does, "\"}"
                ),)+)?
            ),
            "]}"
        );

        #[cfg(target_arch = "wasm32")]
        const _: () = {
            #[used]
            #[unsafe(link_section = "virtax.plugin")]
            static SECTION: [u8; MANIFEST.len()] = $crate::made::bytes(MANIFEST);

            #[unsafe(no_mangle)]
            extern "C" fn vx_alloc(length: usize) -> usize {
                $crate::made::alloc(length)
            }
        };

        $($crate::hook!($hook);)*
        $($crate::calls!($($call)+);)?
    };
}

/// Texts with a comma between each and the next.
#[doc(hidden)]
#[macro_export]
macro_rules! listed {
    ($(,)?) => { "" };
    ($first:expr $(, $rest:expr)* $(,)?) => { concat!($first $(, ",", $rest)*) };
}

/// The first of what it is given, once however many follow.
#[doc(hidden)]
#[macro_export]
macro_rules! once {
    ($text:literal, $($more:ident)+) => {
        $text
    };
}

/// What a manifest calls a kind of call.
#[doc(hidden)]
#[macro_export]
macro_rules! kind {
    (query) => {
        "query"
    };
    (command) => {
        "command"
    };
    ($other:ident) => {
        compile_error!(concat!(
            "a call is a query or a command, and not a ",
            stringify!($other)
        ))
    };
}

/// The function virtax calls when somebody calls the plugin.
#[doc(hidden)]
#[macro_export]
macro_rules! calls {
    ($($call:ident)+) => {
        const _: () = {
            type Does = fn(&$crate::Call, &$crate::Cluster) -> Result<$crate::Answer, $crate::made::String>;

            // Said here, so that a call of another shape is told of beside
            // its own name, on every target.
            const CALLS: &[(&str, Does)] = &[$((stringify!($call), $call as Does)),+];

            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            extern "C" fn vx_call(at: usize, length: usize) -> i64 {
                $crate::made::call(at, length, CALLS)
            }

            #[cfg(not(target_arch = "wasm32"))]
            let _ = CALLS;
        };
    };
}

/// The function virtax calls for one hook.
#[doc(hidden)]
#[macro_export]
macro_rules! hook {
    (place) => {
        const _: () = {
            // Said here, so that a hook of another shape is told of beside
            // its own name, on every target.
            const HOOK: for<'a, 'b> fn(
                &'b $crate::Place<'a>,
                &'b $crate::Cluster,
            ) -> Option<$crate::Worker<'a>> = place;

            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            extern "C" fn vx_place(at: usize, length: usize) -> i32 {
                $crate::made::place(at, length, HOOK)
            }

            #[cfg(not(target_arch = "wasm32"))]
            let _ = HOOK;
        };
    };
    (init) => {
        const _: () = {
            const HOOK: fn(&$crate::Init, &$crate::Cluster) -> $crate::Verdict = init;

            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            extern "C" fn vx_init(at: usize, length: usize) -> i64 {
                $crate::made::init(at, length, HOOK)
            }

            #[cfg(not(target_arch = "wasm32"))]
            let _ = HOOK;
        };
    };
    (admit) => {
        const _: () = {
            const HOOK: fn(&$crate::Admit, &$crate::Cluster) -> $crate::Verdict = admit;

            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            extern "C" fn vx_admit(at: usize, length: usize) -> i64 {
                $crate::made::admit(at, length, HOOK)
            }

            #[cfg(not(target_arch = "wasm32"))]
            let _ = HOOK;
        };
    };
    (event) => {
        const _: () = {
            const HOOK: fn(&$crate::Events, &$crate::Cluster) = event;

            #[cfg(target_arch = "wasm32")]
            #[unsafe(no_mangle)]
            extern "C" fn vx_event(at: usize, length: usize) {
                $crate::made::event(at, length, HOOK);
            }

            #[cfg(not(target_arch = "wasm32"))]
            let _ = HOOK;
        };
    };
    ($other:ident) => {
        compile_error!(concat!(
            "virtax asks no plugin at ",
            stringify!($other),
            ": the hooks are init, place, admit and event, and what it can be called for stands in calls"
        ));
    };
}

/// The bytes of `text`, for a section of the module.
#[must_use]
pub const fn bytes<const N: usize>(text: &str) -> [u8; N] {
    let from = text.as_bytes();
    let mut bytes = [0; N];
    let mut at = 0;
    while at < N {
        bytes[at] = from[at];
        at += 1;
    }
    bytes
}

/// Stops the build of a plugin whose words would not stand in JSON as they
/// are.
pub const fn plain(words: &str) {
    let words = words.as_bytes();
    let mut at = 0;
    while at < words.len() {
        assert!(
            words[at] >= b' ' && words[at] != b'"' && words[at] != b'\\',
            "what a plugin says of itself holds no quotes, backslashes or line breaks"
        );
        at += 1;
    }
}
