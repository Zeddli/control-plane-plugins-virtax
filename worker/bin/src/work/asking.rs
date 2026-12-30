//! One question of a registry for each name the disks of this worker ask at
//! once: the first disk asks, and every disk asked of the same name while
//! that question goes on waits on it and takes its answer. A registry that
//! answers that it is busy is asked again once for them all, and holds
//! every question to it, of any name, until it may be asked again. A digest
//! it answers stands for [`how_long_a_name_stands`] on this worker: a disk asked of the
//! same name within it takes that digest and asks nothing; one written with
//! its digest is asked once. Once the time has passed, the registry is
//! asked first whether the name still stands for what it did, by a HEAD
//! where it answers one. A failure is never kept. All of it is in this
//! program's memory alone.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use sha2::Digest as _;

use crate::maker::{Maker, Resolution};
use crate::names::ImageDigest;
use crate::state::Image;

/// What a question has come to so far, as those who wait on it see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Asked {
    /// Asked, and not answered yet.
    Asking,
    /// The registry answered that it is busy: what it answered, and when it
    /// is asked again, in a disk's words for why it is not ready.
    Busy(String),
    /// The answer: the digest, or why the disk fails.
    Answered(Result<ImageDigest, String>),
}

const A_NAME_STANDS: Duration = Duration::from_secs(5 * 60);

/// How long a digest a registry answered for a name stands on this worker.
pub(super) fn how_long_a_name_stands() -> Duration {
    A_NAME_STANDS
}

/// What makes two disks' questions one: the name as it is written, the
/// architecture whose variant is asked, and the credential it is asked
/// with, kept as its SHA-256 alone. A credential changed between two disks
/// is another question.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Key {
    image: String,
    architecture: &'static str,
    credentials: Option<[u8; 32]>,
}

impl Key {
    pub(super) fn of(image: &Image) -> Self {
        Self {
            image: image.image.clone(),
            architecture: image.architecture().oci(),
            credentials: image.credentials.as_ref().map(|given| {
                let mut hashed = sha2::Sha256::new();
                hashed.update(given.username.len().to_le_bytes());
                hashed.update(given.username.as_bytes());
                hashed.update(given.password.as_bytes());
                hashed.finalize().into()
            }),
        }
    }

    /// Whether the name is written with its digest (`name@sha256:…`): what
    /// it stands for never changes, and its answer is kept for good.
    fn pinned(&self) -> bool {
        self.image.contains('@')
    }
}

/// One question under way.
pub(super) struct Question {
    said: watch::Sender<Asked>,
    /// How many disks wait on it now.
    waiting: AtomicUsize,
}

impl Question {
    pub(super) fn subscribe(&self) -> watch::Receiver<Asked> {
        self.said.subscribe()
    }
}

/// A disk's place among those who wait on a question, given up when the
/// disk no longer waits.
pub(super) struct Waiting(Arc<Question>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The questions under way, and the registries that hold them.
#[derive(Default)]
pub(super) struct Asks {
    under_way: Mutex<HashMap<Key, Arc<Question>>>,
    /// What registries answered names stand for, each with when: kept
    /// past its time too, for the registry to be asked whether it still
    /// stands.
    kept: Mutex<HashMap<Key, (Resolution, Instant)>>,
    /// Each registry that answered that it is busy, and until when it is
    /// asked nothing.
    held: Mutex<HashMap<String, Instant>>,
}

/// How often a question held for its registry looks whether anyone still
/// waits on it.
const LOOKED_AGAIN: Duration = Duration::from_millis(100);

impl Asks {
    /// The question under way for `image`, made and asked by `maker` when
    /// there is none, and this disk's place among those who wait on it.
    pub(super) fn join(
        self: &Arc<Self>,
        image: &Image,
        maker: &Arc<dyn Maker>,
        first_pause: Duration,
        longest_pause: Duration,
    ) -> (Arc<Question>, Waiting) {
        let key = Key::of(image);
        if let Some(digest) = self.kept(&key) {
            let question = Arc::new(Question {
                said: watch::Sender::new(Asked::Answered(Ok(digest))),
                waiting: AtomicUsize::new(1),
            });
            let waiting = Waiting(Arc::clone(&question));
            return (question, waiting);
        }
        let mut under_way = super::lock(&self.under_way);
        let question = match under_way.get(&key) {
            Some(question) => Arc::clone(question),
            None => {
                let question = Arc::new(Question {
                    said: watch::Sender::new(Asked::Asking),
                    waiting: AtomicUsize::new(0),
                });
                under_way.insert(key.clone(), Arc::clone(&question));
                tokio::spawn(Arc::clone(self).ask(
                    key,
                    Arc::clone(&question),
                    Arc::clone(maker),
                    image.clone(),
                    first_pause,
                    longest_pause,
                ));
                question
            }
        };
        question.waiting.fetch_add(1, Ordering::AcqRel);
        let waiting = Waiting(Arc::clone(&question));
        (question, waiting)
    }

    /// Lets `question` go as the one under way for `key`, before its answer
    /// is handed out: a disk asked from then on asks anew.
    fn forget(&self, key: &Key, question: &Arc<Question>) {
        let mut under_way = super::lock(&self.under_way);
        if under_way
            .get(key)
            .is_some_and(|found| Arc::ptr_eq(found, question))
        {
            under_way.remove(key);
        }
    }

    /// The digest kept for `key`, while it stands.
    fn kept(&self, key: &Key) -> Option<ImageDigest> {
        super::lock(&self.kept)
            .get(key)
            .filter(|(_, at)| key.pinned() || at.elapsed() < how_long_a_name_stands())
            .map(|(resolved, _)| resolved.digest.clone())
    }

    /// What `key` stood for when it was last answered, its time passed.
    fn known(&self, key: &Key) -> Option<Resolution> {
        super::lock(&self.kept)
            .get(key)
            .map(|(resolved, _)| resolved.clone())
    }

    fn held_until(&self, registry: &str) -> Option<Instant> {
        super::lock(&self.held).get(registry).copied()
    }

    fn hold(&self, registry: &str, until: Instant) {
        let mut held = super::lock(&self.held);
        let at = held.entry(registry.to_owned()).or_insert(until);
        *at = (*at).max(until);
    }

    /// Asks the registry for `image` until it answers anything but that it
    /// is busy, or until no disk waits on the question any more: never
    /// while the registry is held, and after a busy answer no sooner than
    /// the longer of our pause, which doubles up to `longest_pause`, and the
    /// registry's own Retry-After.
    async fn ask(
        self: Arc<Self>,
        key: Key,
        question: Arc<Question>,
        maker: Arc<dyn Maker>,
        image: Image,
        first_pause: Duration,
        longest_pause: Duration,
    ) {
        let registry = crate::maker::registry(&image.image).to_owned();
        let mut pause = first_pause;
        let (mut times, mut since) = (0, None);
        loop {
            while let Some(until) = self.held_until(&registry)
                && until > Instant::now()
            {
                if question.waiting.load(Ordering::Acquire) == 0 {
                    return self.forget(&key, &question);
                }
                tokio::time::sleep_until(until.min(Instant::now() + LOOKED_AGAIN)).await;
            }
            if question.waiting.load(Ordering::Acquire) == 0 {
                return self.forget(&key, &question);
            }
            let (asking, asked, known) = (Arc::clone(&maker), image.clone(), self.known(&key));
            let resolved =
                tokio::task::spawn_blocking(move || asking.resolve_knowing(&asked, known.as_ref()))
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|resolved| resolved);
            match resolved {
                Err(error) if let Some(retry_after) = busy(&error) => {
                    times += 1;
                    let since = *since.get_or_insert_with(std::time::SystemTime::now);
                    let wait = pause.max(retry_after.unwrap_or_default());
                    tracing::warn!(image = image.image, pause = ?wait, waiting = question.waiting.load(Ordering::Acquire), "the disk's image's registry answered what may change: it is asked again: {error:#}");
                    self.hold(&registry, Instant::now() + wait);
                    question.said.send_replace(Asked::Busy(format!(
                        "{error:#}; {}",
                        virtax_images::asked_again(times, since, wait)
                    )));
                    pause = (pause * 2).min(longest_pause);
                }
                resolved => {
                    {
                        let mut kept = super::lock(&self.kept);
                        match &resolved {
                            Ok(resolved) => {
                                kept.insert(key.clone(), (resolved.clone(), Instant::now()));
                            }
                            Err(_) => {
                                kept.remove(&key);
                            }
                        }
                    }
                    self.forget(&key, &question);
                    question.said.send_replace(Asked::Answered(
                        resolved
                            .map(|resolved| resolved.digest)
                            .map_err(|error| format!("{error:#}")),
                    ));
                    return;
                }
            }
        }
    }
}

/// What a busy registry said of when to ask it again, when `error` is its
/// busy answer: none when it said nothing.
fn busy(error: &anyhow::Error) -> Option<Option<Duration>> {
    match error.downcast_ref::<virtax_images::ImageError>() {
        Some(virtax_images::ImageError::Busy { retry_after, .. }) => Some(*retry_after),
        _ => None,
    }
}

#[cfg(test)]
#[path = "asking_tests.rs"]
mod tests;
