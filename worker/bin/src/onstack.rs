//! The signal handlers of this process, Rust's, run on the alternate signal
//! stack. The worker links Go (worker/images, a c-archive): a signal that
//! lands on a thread while it runs Go code would otherwise run its handler,
//! and the kernel's frame, on that goroutine's small stack, past its end
//! into the next one, and Go's collector then finds a goroutine it cannot
//! unwind and ends the process. Go asks every handler a program that calls
//! Go installs to have SA_ONSTACK; signal-hook's, under tokio's signals,
//! has not.
//!
//! Nothing else of the worker may install a handler: clippy's
//! `disallowed-methods` (worker/bin/clippy.toml) refuses tokio's `signal`,
//! `sigaction` and `signal` of libc and nix outside this file, and a test
//! reads the sources for them too.
#![allow(clippy::disallowed_methods)]

use tokio::signal::unix::{Signal, SignalKind};

/// Registers the child signal now, so that tokio's reaping of children
/// dropped before they ended never installs its handler later, then gives
/// every handler of the process that lacks it SA_ONSTACK: those registered
/// so far, which is all of them once the program's own signals are. Go's
/// own handlers have it already. Within a tokio runtime.
pub fn handlers_on_their_own_stacks() -> std::io::Result<()> {
    drop(tokio::signal::unix::signal(SignalKind::child())?);
    for number in 1..=libc::SIGRTMAX() {
        on_its_own_stack(number);
    }
    Ok(())
}

/// The one way this worker listens for a signal: registered with tokio,
/// then every handler given SA_ONSTACK ([`handlers_on_their_own_stacks`]),
/// so that a signal listened for later comes with it too.
pub fn signal(kind: SignalKind) -> std::io::Result<Signal> {
    let listened = tokio::signal::unix::signal(kind)?;
    handlers_on_their_own_stacks()?;
    Ok(listened)
}

/// Gives the handler of signal `number`, if it has one of its own, SA_ONSTACK.
fn on_its_own_stack(number: libc::c_int) {
    // SAFETY: an all-zero sigaction is a valid value for sigaction to fill.
    let mut found: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: sigaction reads nothing and fills `found`, which lives through the call.
    if unsafe { libc::sigaction(number, std::ptr::null(), &raw mut found) } != 0 {
        return;
    }
    if found.sa_sigaction == libc::SIG_DFL
        || found.sa_sigaction == libc::SIG_IGN
        || found.sa_flags & libc::SA_ONSTACK != 0
    {
        return;
    }
    found.sa_flags |= libc::SA_ONSTACK;
    // SAFETY: the handler, its mask and its flags are as they were, SA_ONSTACK added.
    unsafe { libc::sigaction(number, &raw const found, std::ptr::null_mut()) };
}

/// The test binary's handlers, set before its first test as the worker's
/// are at its start: its tests spawn children by the hundred while others
/// run Go.
#[cfg(test)]
#[used]
#[unsafe(link_section = ".init_array")]
static IN_TESTS: extern "C" fn() = {
    extern "C" fn in_tests() {
        if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            let _ = runtime.block_on(async { handlers_on_their_own_stacks() });
        }
    }
    in_tests
};

#[cfg(test)]
mod tests {
    /// Signal `number`'s handler as installed: none for the default or
    /// ignored, else whether it has SA_ONSTACK.
    fn installed(number: libc::c_int) -> Option<bool> {
        // SAFETY: an all-zero sigaction is a valid value for sigaction to fill.
        let mut found: libc::sigaction = unsafe { std::mem::zeroed() };
        // SAFETY: sigaction reads nothing and fills `found`, which lives through the call.
        let read = unsafe { libc::sigaction(number, std::ptr::null(), &raw mut found) };
        (read == 0 && found.sa_sigaction != libc::SIG_DFL && found.sa_sigaction != libc::SIG_IGN)
            .then_some(found.sa_flags & libc::SA_ONSTACK != 0)
    }

    /// A child dropped before it ends, as tests and the worker drop some,
    /// has tokio reap it on the child signal: that signal's handler runs on
    /// the alternate stack, as Go asks of a program that calls it.
    ///
    /// In a test binary this can hold without this file: in a c-archive,
    /// Go's initsig adds SA_ONSTACK (setsigstack) to the handlers already
    /// there when Go starts, and the constructor here registers SIGCHLD
    /// before it may. The worker registers its handlers after Go has
    /// started, and relies on this file for them.
    #[tokio::test]
    async fn the_child_signal_s_handler_runs_on_its_own_stack_once_tokio_reaps_an_orphan() {
        let child = tokio::process::Command::new("sleep")
            .arg("0.1")
            .spawn()
            .expect("a child");
        drop(child);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            installed(libc::SIGCHLD),
            Some(true),
            "SIGCHLD's handler has SA_ONSTACK"
        );
    }

    /// The stop signals a worker listens for run their handlers on the
    /// alternate stack.
    #[tokio::test]
    async fn the_stop_signals_handlers_run_on_their_own_stacks() {
        crate::ending::within(std::time::Duration::from_secs(60)).expect("listening");
        assert_eq!(installed(libc::SIGTERM), Some(true));
        assert_eq!(installed(libc::SIGINT), Some(true));
    }

    /// Nothing of the worker's own listens for a signal but through
    /// [`super::signal`]: no other file names tokio's `signal`, signal-hook
    /// or sigaction, so that none comes without SA_ONSTACK.
    #[test]
    fn nothing_but_onstack_registers_a_signal_handler() {
        let mut found = Vec::new();
        let mut directories =
            vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(&directory)
                .expect("the sources")
                .flatten()
            {
                let path = entry.path();
                if path.is_dir() {
                    directories.push(path);
                    continue;
                }
                if path.extension().is_none_or(|extension| extension != "rs")
                    || path.file_name().is_some_and(|name| name == "onstack.rs")
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("a source");
                for (at, line) in text.lines().enumerate() {
                    // tokio's own `signal`, by any path, or signal-hook's
                    // or sigaction itself; SignalKind alone registers nothing.
                    let tokio_s = line.contains("tokio::signal")
                        && line
                            .replace("tokio::signal::unix", "")
                            .replace("SignalKind", "")
                            .contains("signal");
                    if tokio_s || line.contains("signal_hook") || line.contains("sigaction(") {
                        found.push(format!("{}:{}: {}", path.display(), at + 1, line.trim()));
                    }
                }
            }
        }
        assert!(
            found.is_empty(),
            "registers a signal outside onstack.rs: {found:#?}"
        );
    }

    /// Every handler installed in this process, ours, Go's and Rust's own,
    /// runs on the alternate stack, once the worker's signals are listened
    /// for and tokio has reaped a child dropped before it ended.
    #[tokio::test]
    async fn every_handler_installed_runs_on_its_own_stack() {
        crate::ending::within(std::time::Duration::from_secs(60)).expect("listening");
        let _stop = virtax_program::stop_on_signals().expect("listening");
        super::handlers_on_their_own_stacks().expect("given");
        drop(
            tokio::process::Command::new("true")
                .spawn()
                .expect("a child"),
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let without: Vec<libc::c_int> = (1..=libc::SIGRTMAX())
            .filter(|number| installed(*number) == Some(false))
            .collect();
        assert!(
            without.is_empty(),
            "handlers without SA_ONSTACK: {without:?}"
        );
    }
}
