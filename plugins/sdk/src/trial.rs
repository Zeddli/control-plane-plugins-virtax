//! A cluster to try a plugin on: a machine, some workers and the plugin's
//! settings, for the plugin's own tests.
//!
//! ```ignore
//! let on = Trial::new()
//!     .setting("full_at", "50")
//!     .worker(On { name: "w1", memory: 64 << 30, ..On::default() })
//!     .worker(On { name: "w2", shared_here: 1 << 30, ..On::default() })
//!     .place(super::place);
//! assert_eq!(on.as_deref(), Some("w2"));
//! ```

use lockstep_types::place::{Placing, Why, write};
use prost::Message;

use crate::{Cluster, Machine, Place, Worker};

/// A worker of a trial, all its fields as the hook will read them, and the
/// flags it may have.
pub use lockstep_types::place::{PINNED, PUTS_AWAY, SIZE_UNKNOWN, Worker as On};

/// What a hook is asked in a trial.
#[derive(Debug)]
pub struct Trial<'a> {
    cluster: Cluster,
    machine: Machine,
    why: Why,
    workers: Vec<On<'a>>,
}

impl Default for Trial<'_> {
    fn default() -> Self {
        Self {
            cluster: Cluster::default(),
            machine: Machine {
                id: String::from("mch_1"),
                name: String::from("m1"),
                cpus: 1,
                memory: 1 << 30,
                ..Machine::default()
            },
            why: Why::Create,
            workers: Vec::new(),
        }
    }
}

impl<'a> Trial<'a> {
    /// A machine of one processor and 1 GiB that is being created, and no
    /// worker yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The plugin's setting `key` is `value`.
    #[must_use]
    pub fn setting(mut self, key: &str, value: &str) -> Self {
        self.cluster
            .settings
            .insert(String::from(key), String::from(value));
        self
    }

    /// It is `machine` that is placed, for `why`.
    #[must_use]
    pub fn machine(mut self, machine: Machine, why: Why) -> Self {
        self.machine = machine;
        self.why = why;
        self
    }

    /// One more worker the machine fits on.
    #[must_use]
    pub fn worker(mut self, worker: On<'a>) -> Self {
        self.workers.push(worker);
        self
    }

    /// The name of the worker `hook` chooses.
    ///
    /// # Panics
    ///
    /// When the workers are more than an input can hold.
    #[must_use]
    pub fn place(
        &self,
        hook: for<'x, 'y> fn(&'y Place<'x>, &'y Cluster) -> Option<Worker<'x>>,
    ) -> Option<String> {
        let input = write(
            &Placing {
                why: self.why,
                cpus: self.machine.cpus,
                memory: self.machine.memory,
                view: &self.machine.encode_to_vec(),
            },
            &self.workers,
        )
        .expect("an input that short");
        let asked = Place::read(&input).expect("the layout it was written in");
        hook(&asked, &self.cluster).map(|worker| String::from(worker.name()))
    }
}
