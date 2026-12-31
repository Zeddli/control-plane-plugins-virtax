//! The functions of the host a module may import: what a plugin asks virtax
//! for while it is asked itself. Each has its price in the plugin's own fuel,
//! and what a hook may not use stops the plugin.

use lockstep_types::{Kind, Label, Level, Page, Query, Scan, names};
use prost::Message;
use prost::encoding::{encoded_len_varint, key_len};
use wasmi::{Caller, Error, Extern, Func, FuncType, Memory, Store, TrapCode, ValType};

use crate::call::{Cluster, Data};
use crate::failure::{Failure, Refused, caught};
use crate::limits::{self, price};

/// A function of the host a module may import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Import {
    ConfigGet,
    Get,
    List,
    Total,
    KvGet,
    KvScan,
    KvPut,
    KvDelete,
    Log,
}

impl Import {
    const ALL: [Self; 9] = [
        Self::ConfigGet,
        Self::Get,
        Self::List,
        Self::Total,
        Self::KvGet,
        Self::KvScan,
        Self::KvPut,
        Self::KvDelete,
        Self::Log,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::ConfigGet => names::CONFIG_GET,
            Self::Get => names::GET,
            Self::List => names::LIST,
            Self::Total => names::TOTAL,
            Self::KvGet => names::KV_GET,
            Self::KvScan => names::KV_SCAN,
            Self::KvPut => names::KV_PUT,
            Self::KvDelete => names::KV_DELETE,
            Self::Log => names::LOG,
        }
    }

    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|import| import.name() == name)
    }

    pub(crate) fn ty(self) -> FuncType {
        const I32: ValType = ValType::I32;
        match self {
            Self::ConfigGet | Self::KvGet | Self::KvScan | Self::KvPut => {
                FuncType::new([I32; 4], [I32])
            }
            Self::Get | Self::List => FuncType::new([I32; 5], [I32]),
            Self::Total => FuncType::new([I32; 6], [I32]),
            Self::KvDelete => FuncType::new([I32; 2], [I32]),
            Self::Log => FuncType::new([I32; 3], []),
        }
    }

    pub(crate) fn of(self, store: &mut Store<Data<'_>>) -> Extern {
        macro_rules! calls {
            ($does:ident($($given:ident),*)) => {
                Func::wrap(store, |caller: Calls<'_, '_>, $($given: i32),*| {
                    caught(|| $does(caller, $($given),*))
                })
            };
        }
        match self {
            Self::ConfigGet => calls!(config_get(key, key_length, into, room)),
            Self::Get => calls!(get(kind, id, id_length, into, room)),
            Self::List => calls!(list(kind, query, query_length, into, room)),
            Self::Total => calls!(total(key, key_length, value, value_length, into, room)),
            Self::KvGet => calls!(kv_get(key, key_length, into, room)),
            Self::KvScan => calls!(kv_scan(query, query_length, into, room)),
            Self::KvPut => calls!(kv_put(key, key_length, value, value_length)),
            Self::KvDelete => calls!(kv_delete(key, key_length)),
            Self::Log => calls!(log(level, text, length)),
        }
        .into()
    }
}

/// The plugin that calls, as every function here meets it.
type Calls<'a, 'b> = Caller<'a, Data<'b>>;

fn stop(failure: Failure) -> Error {
    Error::host(Refused(failure))
}

/// Takes `price` from the fuel the plugin has left.
fn pay(caller: &mut Calls<'_, '_>, price: u64) -> Result<(), Error> {
    let left = caller
        .get_fuel()?
        .checked_sub(price)
        .ok_or(TrapCode::OutOfFuel)?;
    caller.set_fuel(left)
}

/// What `length` bytes cost. A length has no sign, whatever the plugin says.
fn bytes(length: i32) -> u64 {
    u64::from(length.cast_unsigned()).saturating_mul(price::BYTE)
}

fn memory_of(caller: &Calls<'_, '_>) -> Result<Memory, Error> {
    caller
        .get_export(names::MEMORY)
        .and_then(Extern::into_memory)
        .ok_or_else(|| Error::new("the memory is gone from a checked module"))
}

/// Takes the price of a thing that was put together for the plugin, beside
/// what an answer costs.
fn pay_for(caller: &mut Calls<'_, '_>, thing: &[u8]) -> Result<(), Error> {
    let length = u64::try_from(thing.len()).unwrap_or(u64::MAX);
    pay(caller, length.saturating_mul(price::TOLD))
}

/// The `length` bytes at `at`, when all of them are there.
pub(crate) fn within(memory: &mut [u8], at: i32, length: i32) -> Option<&mut [u8]> {
    let from = usize::try_from(at.cast_unsigned()).ok()?;
    let length = usize::try_from(length.cast_unsigned()).ok()?;
    memory.get_mut(from..from.checked_add(length)?)
}

/// What the plugin says at `at`, `length` long: paid for before a byte of it
/// is looked at.
fn said(caller: &mut Calls<'_, '_>, at: i32, length: i32) -> Result<Vec<u8>, Error> {
    pay(caller, bytes(length))?;
    let memory = memory_of(caller)?;
    within(memory.data_mut(caller), at, length)
        .map(|said| said.to_vec())
        .ok_or_else(|| stop(Failure::Memory))
}

/// A message the plugin says: one that cannot be read is no question.
fn asked<M: Message + Default>(
    caller: &mut Calls<'_, '_>,
    at: i32,
    length: i32,
) -> Result<M, Error> {
    M::decode(said(caller, at, length)?.as_slice()).map_err(|_| stop(Failure::Misused))
}

/// Answers `answer`: written where the plugin has `room` for it, and nothing
/// of it where it has too little. Its whole length either way, and that is
/// paid for: the node has the answer ready by then.
fn answer(caller: &mut Calls<'_, '_>, into: i32, room: i32, answer: &[u8]) -> Result<i32, Error> {
    let length = i32::try_from(answer.len()).map_err(|_| Error::new("an answer is too long"))?;
    pay(caller, bytes(length))?;
    if room.cast_unsigned() < length.cast_unsigned() {
        return Ok(length);
    }
    let memory = memory_of(caller)?;
    within(memory.data_mut(caller), into, length)
        .ok_or_else(|| stop(Failure::Memory))?
        .copy_from_slice(answer);
    Ok(length)
}

/// Lets a call through whose hook may look for things, which `place` may
/// not: it is asked for each of many machines, and told what it needs.
fn may_look_around(caller: &Calls<'_, '_>) -> Result<(), Error> {
    match caller.data().hook.looks_around() {
        true => Ok(()),
        false => Err(stop(Failure::Misused)),
    }
}

/// Lets a call through where the plugin may write its own rows.
fn may_write(caller: &Calls<'_, '_>) -> Result<(), Error> {
    match caller.data().writes {
        true => Ok(()),
        false => Err(stop(Failure::Misused)),
    }
}

fn kind_of(kind: i32) -> Result<Kind, Error> {
    Kind::of(kind).ok_or_else(|| stop(Failure::Misused))
}

/// [`names::CONFIG_GET`].
fn config_get(
    mut caller: Calls<'_, '_>,
    key: i32,
    key_length: i32,
    into: i32,
    room: i32,
) -> Result<i32, Error> {
    pay(&mut caller, price::CALL)?;
    let key = said(&mut caller, key, key_length)?;
    let cluster = caller.data().cluster;
    // A key that is no text is the key of no setting.
    let value = std::str::from_utf8(&key)
        .ok()
        .and_then(|key| cluster.setting(key));
    match value {
        Some(value) => answer(&mut caller, into, room, value.as_bytes()),
        None => Ok(names::NONE),
    }
}

/// [`names::GET`].
fn get(
    mut caller: Calls<'_, '_>,
    kind: i32,
    id: i32,
    id_length: i32,
    into: i32,
    room: i32,
) -> Result<i32, Error> {
    pay(&mut caller, price::CALL + price::ROW)?;
    let kind = kind_of(kind)?;
    if kind == Kind::LabelTotal {
        // It has no id: one of them is a total.
        return Err(stop(Failure::Misused));
    }
    let id = said(&mut caller, id, id_length)?;
    let cluster = caller.data().cluster;
    let thing = std::str::from_utf8(&id)
        .ok()
        .and_then(|id| cluster.thing(kind, id));
    match thing {
        Some(thing) => {
            pay_for(&mut caller, &thing)?;
            answer(&mut caller, into, room, &thing)
        }
        None => Ok(names::NONE),
    }
}

/// [`names::LIST`].
fn list(
    mut caller: Calls<'_, '_>,
    kind: i32,
    query: i32,
    query_length: i32,
    into: i32,
    room: i32,
) -> Result<i32, Error> {
    pay(&mut caller, price::CALL)?;
    may_look_around(&caller)?;
    let kind = kind_of(kind)?;
    let query: Query = asked(&mut caller, query, query_length)?;
    if kind == Kind::LabelTotal && query.label.is_none() {
        return Err(stop(Failure::Misused));
    }
    let cluster = caller.data().cluster;
    let page = page_of(&mut caller, cluster, kind, &query)?;
    answer(&mut caller, into, room, &page.encode_to_vec())
}

fn page_of(
    caller: &mut Calls<'_, '_>,
    cluster: &dyn Cluster,
    kind: Kind,
    query: &Query,
) -> Result<Page, Error> {
    let label = query
        .label
        .as_ref()
        .map(|Label { key, value }| (key.as_str(), value.as_str()));
    let most = match query.most {
        0 => usize::MAX,
        most => usize::try_from(most).unwrap_or(usize::MAX),
    };
    let mut page = Page::default();
    let mut length = 0;
    let mut last = None;
    for thing in cluster.things(kind, label, query.after.as_deref()) {
        if page.things.len() >= most || length >= limits::PAGE {
            page.next = last;
            return Ok(page);
        }
        pay(caller, price::ROW)?;
        let Some((id, thing)) = thing else {
            continue;
        };
        pay_for(caller, &thing)?;
        length += key_len(1) + encoded_len_varint(thing.len() as u64) + thing.len();
        page.things.push(thing);
        last = Some(id);
    }
    Ok(page)
}

/// [`names::TOTAL`].
fn total(
    mut caller: Calls<'_, '_>,
    key: i32,
    key_length: i32,
    value: i32,
    value_length: i32,
    into: i32,
    room: i32,
) -> Result<i32, Error> {
    pay(&mut caller, price::CALL + price::ROW)?;
    may_look_around(&caller)?;
    let key = said(&mut caller, key, key_length)?;
    let value = said(&mut caller, value, value_length)?;
    let cluster = caller.data().cluster;
    let total = match (std::str::from_utf8(&key), std::str::from_utf8(&value)) {
        (Ok(key), Ok(value)) => cluster.total(key, value),
        // No machine has a label that is no text.
        _ => lockstep_types::Total::default(),
    };
    answer(&mut caller, into, room, &total.encode_to_vec())
}

/// [`names::KV_GET`].
fn kv_get(
    mut caller: Calls<'_, '_>,
    key: i32,
    key_length: i32,
    into: i32,
    room: i32,
) -> Result<i32, Error> {
    pay(&mut caller, price::CALL + price::ROW)?;
    let key = said(&mut caller, key, key_length)?;
    // The row may be one this call wrote, which is the store's own.
    match caller.data().rows.get(&key).map(<[u8]>::to_vec) {
        Some(value) => answer(&mut caller, into, room, &value),
        None => Ok(names::NONE),
    }
}

/// [`names::KV_SCAN`].
fn kv_scan(
    mut caller: Calls<'_, '_>,
    query: i32,
    query_length: i32,
    into: i32,
    room: i32,
) -> Result<i32, Error> {
    pay(&mut caller, price::CALL)?;
    let scan: Scan = asked(&mut caller, query, query_length)?;
    let mut left = caller.get_fuel()?;
    let rows = caller.data().rows.scan(&scan, || {
        left = left.checked_sub(price::ROW).ok_or(TrapCode::OutOfFuel)?;
        Ok::<(), Error>(())
    })?;
    caller.set_fuel(left)?;
    answer(&mut caller, into, room, &rows.encode_to_vec())
}

/// [`names::KV_PUT`].
fn kv_put(
    mut caller: Calls<'_, '_>,
    key: i32,
    key_length: i32,
    value: i32,
    value_length: i32,
) -> Result<i32, Error> {
    pay(&mut caller, price::CALL + price::KEPT)?;
    may_write(&caller)?;
    let key = said(&mut caller, key, key_length)?;
    let value = said(&mut caller, value, value_length)?;
    match caller.data_mut().rows.put(&key, &value) {
        true => Ok(0),
        false => Ok(names::NONE),
    }
}

/// [`names::KV_DELETE`].
fn kv_delete(mut caller: Calls<'_, '_>, key: i32, key_length: i32) -> Result<i32, Error> {
    pay(&mut caller, price::CALL + price::KEPT)?;
    may_write(&caller)?;
    let key = said(&mut caller, key, key_length)?;
    match caller.data_mut().rows.delete(&key) {
        true => Ok(0),
        false => Ok(names::NONE),
    }
}

/// [`names::LOG`].
fn log(mut caller: Calls<'_, '_>, level: i32, text: i32, length: i32) -> Result<(), Error> {
    pay(&mut caller, price::CALL)?;
    let level = Level::of(level).ok_or_else(|| stop(Failure::Misused))?;
    let text = said(&mut caller, text, length)?;
    let data = caller.data_mut();
    data.lines += 1;
    if data.lines <= limits::LOG_LINES {
        data.cluster.log(
            level,
            &plain(&String::from_utf8_lossy(&text), limits::LOG_LINE),
        );
    }
    Ok(())
}

/// `words` as they can stand in a log and on a terminal, at most `most` bytes
/// of them: a plugin may well say what somebody else wrote in a label.
pub(crate) fn plain(words: &str, most: usize) -> String {
    let words = &words[..words.floor_char_boundary(most)];
    words
        .chars()
        .map(|letter| match letter.is_control() {
            true => ' ',
            false => letter,
        })
        .collect()
}
