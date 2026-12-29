//! What a plugin says of itself: the manifest [`plugin!`](crate::plugin)
//! writes into the module as it is compiled.

/// Declares a plugin: what it is called, the hooks it is asked at, each a
/// function of that name in the same module, and the settings it reads.
///
/// ```ignore
/// plugin! {
///     name: "near",
///     about: "Puts a machine beside the memory it shares",
///     hooks: { place },
///     settings: { "full_at": "When a worker counts as full" },
/// }
/// ```
///
/// Its version is that of its package. The words stand in JSON as they are
/// written, so they hold no quotes, backslashes or line breaks.
#[macro_export]
macro_rules! plugin {
    (
        name: $name:literal,
        about: $about:literal,
        hooks: { $hook:ident $(, $hooks:ident)* $(,)? }
        $(, settings: {
            $key:literal : $said:literal $(, $keys:literal : $says:literal)* $(,)?
        })?
        $(,)?
    ) => {
        const _: () = {
            $crate::made::plain($name);
            $crate::made::plain($about);
            $(
                $crate::made::plain($key);
                $crate::made::plain($said);
                $(
                    $crate::made::plain($keys);
                    $crate::made::plain($says);
                )*
            )?
            assert!($crate::made::ABI == 1, "the manifest below is of abi 1");
        };

        /// What the plugin says of itself, as virtax reads it.
        pub const MANIFEST: &str = concat!(
            "{\"abi\":1,\"name\":\"", $name,
            "\",\"version\":\"", env!("CARGO_PKG_VERSION"),
            "\",\"about\":\"", $about,
            "\",\"hooks\":[\"", stringify!($hook), "\"",
            $(",\"", stringify!($hooks), "\"",)*
            "],\"settings\":[",
            $(
                "{\"key\":\"", $key, "\",\"about\":\"", $said, "\"}",
                $(",{\"key\":\"", $keys, "\",\"about\":\"", $says, "\"}",)*
            )?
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

        $crate::hook!($hook);
        $($crate::hook!($hooks);)*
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
    ($other:ident) => {
        compile_error!(concat!(
            "virtax asks no plugin at ",
            stringify!($other),
            " yet: the hooks are init, place and admit"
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
