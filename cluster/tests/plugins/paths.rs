//! One log taken to a state in each way a node comes to one, with a digest of
//! what it came to after every change.

use prost::Message;
use sha2::{Digest, Sha256};
use virtax_cluster::apply::{Outcome, apply_again, apply_noting};
use virtax_cluster::proto::Change;
use virtax_cluster::state::State;

use super::log::RULES;
use super::{adapter, canonical, generator};

/// A way a node comes to its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    /// Every change applied once, by a process that never stops.
    Straight,
    /// Every change repeated on a spare copy, after the state that is read
    /// has it: every node keeps such a copy.
    Repeated,
    /// By a process that stops every few changes and starts again from the
    /// state it kept, with no module compiled yet.
    Restarted,
}

pub const PATHS: [Path; 3] = [Path::Straight, Path::Repeated, Path::Restarted];

/// What a node came to, change by change.
#[derive(Clone, PartialEq, Eq)]
pub struct Came(Vec<[u8; 32]>);

impl Came {
    /// The digest over everything: two nodes with the same one came to the
    /// same after every change.
    pub fn to(&self) -> String {
        let last = self.0.last().copied().unwrap_or_default();
        last.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The first bytes of the digest after each change, to be held against
    /// those of another computer.
    pub fn marks(&self) -> impl Iterator<Item = String> {
        let short = |digest: &[u8; 32]| {
            digest[..4]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        };
        self.0.iter().map(short)
    }

    /// The first change after which this node and `other` differ.
    pub fn parts_from(&self, other: &Self) -> Option<usize> {
        self.0
            .iter()
            .zip(&other.0)
            .position(|(one, other)| one != other)
            .or_else(|| (self.0.len() != other.0.len()).then(|| self.0.len().min(other.0.len())))
    }
}

/// How often the whole state is written out for its digest, in changes: each
/// time it is some hundred kilobytes, the modules among them. What a change
/// came to is in every digest.
const WRITTEN_OUT: usize = 41;

/// Every so many changes the process of [`Path::Restarted`] starts again. All
/// that run in this process then compile what they ask anew, which is most of
/// what these tests take.
const RESTARTED: usize = 61;

/// The state a run of `seed` begins from, as a node reads it that kept it.
///
/// The generator's own starts are what the builds before the fifth rules
/// left: for some seeds places of the pool are listed twice. No cluster at
/// later rules has such a state, and a node that has read it from the
/// generator does not hold what one does that has written it out since.
pub fn start(rules: u32, seed: u64) -> adapter::Held {
    let old = adapter::hold_whole(&generator::start(rules, seed));
    adapter::hold_whole(&old.encode())
}

/// Applies `changes` as a node on `path` does, from the start of `seed`: it
/// reads each from the bytes in its log, so that nothing of it but the bytes
/// is the same on two nodes, least of all the order a map has its keys in.
pub fn along(path: Path, seed: u64, changes: &[Change]) -> Came {
    along_from(start(RULES, seed), path, changes)
}

/// [`along`], from `state` on.
pub fn along_from(mut state: State, path: Path, changes: &[Change]) -> Came {
    lockstep_host::forget();
    let shape = canonical::Shape::of(&canonical::descriptors());
    // The state readers have, where this one is the copy beside it.
    let mut read = state.clone();
    let mut chain = [0; 32];
    let mut came = Vec::with_capacity(changes.len());
    for (at, change) in changes.iter().enumerate() {
        let logged = change.encode_to_vec();
        let read_from_it = || Change::decode(&logged[..]).expect("a change");
        let outcome = match path {
            Path::Straight | Path::Restarted => {
                let noted = apply_noting(&mut state, read_from_it());
                assert!(noted.broken.is_none(), "change {at}: {:?}", noted.broken);
                noted.outcome
            }
            Path::Repeated => {
                let noted = apply_noting(&mut read, read_from_it());
                assert!(noted.broken.is_none(), "change {at}: {:?}", noted.broken);
                apply_again(&mut state, read_from_it(), noted.collected)
                    .unwrap_or_else(|broken| panic!("change {at}: {broken}"))
            }
        };
        if path == Path::Restarted && at % RESTARTED == 0 {
            state = adapter::hold_whole(&state.encode());
            lockstep_host::forget();
        }
        let mut next = Sha256::new();
        next.update(chain);
        next.update(written(&shape, &outcome));
        if at % WRITTEN_OUT == 0 || at + 1 == changes.len() {
            next.update(canonical::canonical(&shape, &adapter::whole(&state)));
        }
        chain = next.finalize().into();
        came.push(chain);
    }
    Came(came)
}

/// What a change came to, written out in one way.
pub fn written(shape: &canonical::Shape, outcome: &Outcome) -> Vec<u8> {
    let (how, named, message) = match outcome {
        Outcome::Done(answer) => (String::from("done"), &answer.type_name, &answer.bytes),
        Outcome::Refused(refusal) => (
            format!("refused {}", refusal.reason),
            &refusal.detail_type,
            &refusal.detail,
        ),
    };
    let mut written = how.into_bytes();
    written.extend_from_slice(named.as_bytes());
    written.extend(canonical::canonical_message(shape, named, message));
    written
}
