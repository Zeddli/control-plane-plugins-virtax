//! Puts a machine beside the memory it shares.
//!
//! Machines that start from one point share its memory on a worker, and a
//! worker that has none of it yet must load it first. virtax's own ranking
//! does not look at that: it takes the worker given the least memory for its
//! size, so machines of one point spread out, and every worker loads the same
//! memory again.
//!
//! This plugin compares the workers a machine fits on in this order:
//!
//! 1. A worker that was given more than `full_at` percent of its memory (85
//!    when it is not set) comes after every worker that was not.
//! 2. The worker that has the most of the machine's shared memory comes first.
//! 3. Then virtax's own order.
//!
//! Where the first worker has none of that memory, the plugin has no opinion:
//! virtax's own order finds the same one.

#![no_std]

use core::cmp::Ordering;

use lockstep_plugin::prelude::*;

plugin! {
    name: "near",
    about: "Puts a machine beside the memory it shares",
    hooks: { place },
    settings: {
        "full_at": "The percentage of its memory a worker may have given before others come first: 85 when it is not set",
    },
}

const FULL_AT: u64 = 85;

fn place<'a>(asked: &Place<'a>, cluster: &Cluster) -> Option<Worker<'a>> {
    let full_at = cluster.setting("full_at").percent().unwrap_or(FULL_AT);
    // Most workers have none of the memory, and one look at each is all they
    // cost. Of two that are equal the first that is listed stays, as with
    // virtax.
    let mut best: Option<Worker<'a>> = None;
    for worker in asked.workers().filter(|worker| worker.shared_here() > 0) {
        if best.is_none_or(|best| compared(&worker, &best, full_at).is_lt()) {
            best = Some(worker);
        }
    }
    let best = best?;
    // One that has the memory and is full comes after any that is not.
    let passed_over =
        best.is_given_over(full_at) && asked.workers().any(|worker| !worker.is_given_over(full_at));
    (!passed_over).then_some(best)
}

/// Which of two workers comes first. A function of its own, and no part of
/// the loop: a loop pays, in fuel, for all that stands in it at every turn.
#[inline(never)]
fn compared(one: &Worker<'_>, other: &Worker<'_>, full_at: u64) -> Ordering {
    match other.shared_here().cmp(&one.shared_here()) {
        // The one that was given less for its size is the less full, too.
        Ordering::Equal => one.by_given(other),
        shared => fuller(one, other, full_at).then(shared),
    }
}

#[inline(never)]
fn fuller(one: &Worker<'_>, other: &Worker<'_>, full_at: u64) -> Ordering {
    one.is_given_over(full_at)
        .cmp(&other.is_given_over(full_at))
}

#[cfg(test)]
mod tests {
    use lockstep_plugin::trial::{On, Trial};

    const GIB: u64 = 1 << 30;

    /// A worker of 64 GiB that was given `given` GiB, with `here` GiB of what
    /// the machine shares.
    fn worker(name: &'static str, given: u64, here: u64) -> On<'static> {
        On {
            name,
            memory: 64 * GIB,
            given: given * GIB,
            shared_here: here * GIB,
            shared_to_load: (4 - here) * GIB,
            ..On::default()
        }
    }

    #[test]
    fn a_machine_goes_where_its_memory_is() {
        let on = Trial::new()
            .worker(worker("empty", 0, 0))
            .worker(worker("has-some", 20, 1))
            .worker(worker("has-most", 40, 4))
            .place(super::place);
        assert_eq!(on.as_deref(), Some("has-most"));
    }

    #[test]
    fn a_full_worker_is_passed_over_while_another_is_not_full() {
        let full = worker("full", 55, 4);
        let on = Trial::new().worker(full).worker(worker("some", 40, 1));
        assert_eq!(on.place(super::place).as_deref(), Some("some"));
        // 85 percent of 64 GiB are 54.4: at 54 it is not full yet.
        let on = Trial::new()
            .worker(worker("nearly", 54, 4))
            .worker(worker("some", 40, 1));
        assert_eq!(on.place(super::place).as_deref(), Some("nearly"));
        // With every worker full, what is shared decides again.
        let on = Trial::new().worker(worker("one", 60, 1)).worker(full);
        assert_eq!(on.place(super::place).as_deref(), Some("full"));
    }

    #[test]
    fn an_operator_says_when_a_worker_is_full() {
        let on = |full_at: &str| {
            Trial::new()
                .setting("full_at", full_at)
                .worker(worker("half", 32, 4))
                .worker(worker("empty", 0, 1))
                .place(super::place)
        };
        assert_eq!(on("50").as_deref(), Some("half"), "at 50, not over it");
        assert_eq!(on("49%").as_deref(), Some("empty"));
        assert_eq!(on("lots").as_deref(), Some("half"), "no percentage: 85");
        assert_eq!(on("0").as_deref(), Some("empty"));
        assert_eq!(on("500").as_deref(), Some("half"));
    }

    #[test]
    fn of_workers_with_as_much_the_least_given_is_taken_then_the_first() {
        let on = Trial::new()
            .worker(worker("a", 30, 4))
            .worker(worker("b", 10, 4))
            .worker(worker("c", 10, 4))
            .place(super::place);
        assert_eq!(on.as_deref(), Some("b"));
    }

    #[test]
    fn it_has_no_opinion_where_it_would_take_none_for_its_memory() {
        let nothing = Trial::new()
            .worker(worker("a", 30, 0))
            .worker(worker("b", 10, 0));
        assert_eq!(nothing.place(super::place), None, "nothing is anywhere");
        // The one that has it is full: virtax's own order finds the others.
        let full = Trial::new()
            .worker(worker("full", 60, 4))
            .worker(worker("b", 10, 0));
        assert_eq!(full.place(super::place), None);
        let all_full = Trial::new()
            .worker(worker("a", 60, 0))
            .worker(worker("b", 60, 0));
        assert_eq!(all_full.place(super::place), None);
        assert_eq!(Trial::new().place(super::place), None, "no worker");
    }

    #[test]
    fn a_worker_of_unknown_size_comes_after_those_that_are_not_full() {
        let unknown = On {
            name: "unknown",
            shared_here: 4 * GIB,
            flags: lockstep_plugin::trial::SIZE_UNKNOWN,
            ..On::default()
        };
        let on = Trial::new().worker(unknown).worker(worker("b", 10, 1));
        assert_eq!(on.place(super::place).as_deref(), Some("b"));
        let on = Trial::new().worker(unknown).worker(worker("full", 60, 1));
        assert_eq!(on.place(super::place).as_deref(), Some("unknown"));
    }
}
