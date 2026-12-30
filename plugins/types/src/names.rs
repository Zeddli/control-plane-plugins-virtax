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

/// `get(kind, id, id_len, into, room) -> i32`: one machine, worker, disk,
/// network or point ([`crate::Kind`]) as a plugin sees it, encoded. It
/// answers its whole length, or -1 when there is none; one longer than the
/// room it is given is not written.
pub const GET: &str = "get";

/// `list(kind, query, query_len, into, room) -> i32`: a [`crate::Page`] of
/// the things of a kind a [`crate::Query`] asks for, in the order of their
/// ids. It answers its whole length, as [`GET`] does, and never -1.
pub const LIST: &str = "list";

/// `total(key, key_len, value, value_len, into, room) -> i32`: a
/// [`crate::Total`] of the machines that have the label `key` with `value`
/// and are wanted running or paused. It answers its whole length, as [`GET`]
/// does, and never -1.
pub const TOTAL: &str = "total";

/// `kv_get(key, key_len, into, room) -> i32`: the value of one of the
/// plugin's own rows. It answers its whole length, or -1 when there is no
/// such row.
pub const KV_GET: &str = "kv_get";

/// `kv_scan(query, query_len, into, room) -> i32`: the [`crate::Rows`] a
/// [`crate::Scan`] asks for, in the order of their keys. It answers their
/// whole length, as [`GET`] does, and never -1.
pub const KV_SCAN: &str = "kv_scan";

/// `kv_put(key, key_len, value, value_len) -> i32`: makes one of the plugin's
/// own rows, or writes it anew. It answers 0, or -1 when the row was not
/// written: its key or its value is too long, or the plugin has as many rows,
/// or as much in them, as one may.
pub const KV_PUT: &str = "kv_put";

/// `kv_delete(key, key_len) -> i32`: deletes one of the plugin's own rows. It
/// answers 0, or -1 when there was no such row.
pub const KV_DELETE: &str = "kv_delete";

/// `log(level, text, text_len)`: one line in the log of every node, with the
/// plugin's name ([`crate::Level`]).
pub const LOG: &str = "log";

/// The one memory of a module, by the name it exports it under.
pub const MEMORY: &str = "memory";

/// `vx_alloc(len) -> i32`: where the host may write `len` bytes of input,
/// or 0 when the plugin has no room for them.
pub const ALLOC: &str = "vx_alloc";

/// `vx_place(ptr, len) -> i32`: the position of the worker it chooses in
/// the list it was given, or -1 when it has no opinion.
pub const PLACE: &str = "vx_place";

/// `vx_init(ptr, len) -> i64`: whether the plugin can go by its settings. It
/// is given an [`crate::Init`], and answers a [`crate::Verdict`].
pub const INIT: &str = "vx_init";

/// `vx_admit(ptr, len) -> i64`: whether a change may stand. It is given an
/// [`crate::Admit`], and answers a [`crate::Verdict`].
pub const ADMIT: &str = "vx_admit";

/// `vx_event(ptr, len)`: a change was made. It is given [`crate::Events`],
/// and answers nothing.
pub const EVENT: &str = "vx_event";

/// `vx_call(ptr, len) -> i64`: somebody calls the plugin. It is given a
/// [`crate::Call`], and answers an [`crate::Answer`].
pub const CALL: &str = "vx_call";

/// What a function that answers a length, or a position, answers when there
/// is none.
pub const NONE: i32 = -1;

/// What every hook's export starts with: a module exports no other function
/// under such a name.
pub const PREFIX: &str = "vx_";
