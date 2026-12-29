//! The names a plugin's module and the host know each other's functions by.

/// The version of everything in this crate: what a manifest says in `abi`.
/// Another layout, another message or another function is another version.
pub const ABI: u32 = 1;

/// The custom section of a module that holds its manifest.
pub const MANIFEST: &str = "virtax.plugin";

/// The module every function a plugin may import is of.
pub const IMPORTS: &str = "virtax";

/// `config_get(key, key_len, into, room) -> i32`: one setting, as text. It
/// answers the setting's whole length, or -1 when it is not set; a setting
/// longer than the room it is given is not written.
pub const CONFIG_GET: &str = "config_get";

/// The one memory of a module, by the name it exports it under.
pub const MEMORY: &str = "memory";

/// `vx_alloc(len) -> i32`: where the host may write `len` bytes of input,
/// or 0 when the plugin has no room for them.
pub const ALLOC: &str = "vx_alloc";

/// `vx_place(ptr, len) -> i32`: the position of the worker it chooses in
/// the list it was given, or -1 when it has no opinion.
pub const PLACE: &str = "vx_place";

/// What a function that answers a length, or a position, answers when there
/// is none.
pub const NONE: i32 = -1;

/// What every hook's export starts with: a module exports no other function
/// under such a name.
pub const PREFIX: &str = "vx_";
