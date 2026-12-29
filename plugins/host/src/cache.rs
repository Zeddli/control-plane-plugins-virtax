//! The compiled modules this process keeps, by digest. They are no state: a
//! process that starts has none, and compiles each when it first needs it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::module::{Digest, Plugin, Unfit};

/// How many are kept: twice what a cluster has at most, for a process that
/// goes from one state to another.
const KEPT: usize = 2 * crate::limits::PLUGINS;

#[derive(Default)]
struct Kept {
    by: BTreeMap<Digest, (u64, Arc<Plugin>)>,
    /// Counts up at every use, to tell the one longest unused.
    used: u64,
}

static KEEP: Mutex<Kept> = Mutex::new(Kept {
    by: BTreeMap::new(),
    used: 0,
});

/// Nothing is done under the lock that could leave it half done, so what a
/// thread that panicked left is whole.
fn kept() -> MutexGuard<'static, Kept> {
    KEEP.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The module `digest` stands for, checked and compiled: the one kept, or
/// made of `module`, whose digest it must be.
///
/// # Errors
///
/// As [`Plugin::new`].
pub fn compiled(digest: &Digest, module: &[u8]) -> Result<Arc<Plugin>, Unfit> {
    if let Some(plugin) = found(digest) {
        return Ok(plugin);
    }
    let plugin = Arc::new(Plugin::new(module)?);
    let mut kept = kept();
    kept.used += 1;
    let used = kept.used;
    kept.by.insert(*digest, (used, Arc::clone(&plugin)));
    if kept.by.len() > KEPT
        && let Some(oldest) = kept
            .by
            .iter()
            .min_by_key(|(_, (used, _))| *used)
            .map(|(digest, _)| *digest)
    {
        kept.by.remove(&oldest);
    }
    Ok(plugin)
}

fn found(digest: &Digest) -> Option<Arc<Plugin>> {
    let mut kept = kept();
    kept.used += 1;
    let now = kept.used;
    let (used, plugin) = kept.by.get_mut(digest)?;
    *used = now;
    Some(Arc::clone(plugin))
}

/// Forgets every compiled module, as a process that starts anew has none:
/// each is compiled again when it is next needed, and nothing else changes.
pub fn forget() {
    kept().by.clear();
    #[cfg(feature = "planted")]
    crate::planted::forget();
}
