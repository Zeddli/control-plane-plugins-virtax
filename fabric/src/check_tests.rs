use super::*;
use crate::bfd::Why;

/// A session that comes up after its check failed, with a switch that no
/// longer runs BFD, carries once it has waited for BFD in vain: the check an
/// earlier session failed is not held against it.
#[test]
fn a_session_after_a_failed_check_with_a_switch_without_bfd_carries_once_it_has_waited() {
    let now = Instant::now();
    let failed =
        Check::session_up(true, true, now).changed(Change::Down(Why::DetectionTimeExpired));
    assert_eq!(failed, Check::Failed);
    assert!(!failed.passes());
    let again = Check::session_up(false, true, now);
    assert!(!again.passes(), "it waits for BFD first");
    assert_eq!(again.deadline(), Some(now + WAIT));
    assert_eq!(
        again.waited(now + WAIT / 2),
        again,
        "not before the wait is over"
    );
    let waited = again.waited(now + WAIT);
    assert_eq!(waited, Check::NotRun);
    assert!(
        waited.passes(),
        "a switch that says nothing of BFD leaves the session to its hold time"
    );
    assert_eq!(waited.deadline(), None);
}

/// A switch heard speaking BFD is taken to run it: the session carries only
/// once BFD is up, however long that takes, and not after a path failure.
#[test]
fn a_switch_heard_speaking_bfd_carries_only_once_bfd_is_up() {
    let now = Instant::now();
    let speaking = Check::session_up(false, true, now).heard(State::Down);
    assert_eq!(speaking, Check::Speaking);
    assert_eq!(
        speaking.waited(now + WAIT * 10),
        Check::Speaking,
        "no wait ends it"
    );
    assert!(!speaking.passes());
    let up = speaking.changed(Change::Up);
    assert!(up.passes());
    assert!(!up.changed(Change::Down(Why::DetectionTimeExpired)).passes());
    assert!(!up.changed(Change::Down(Why::NeighborSignaledDown)).passes());
    assert!(
        Check::session_up(true, true, now).passes(),
        "BFD up before the session carries at once"
    );
}

/// A switch that says its BFD is administratively down, whatever came
/// before on the session, and a host that cannot run BFD, leave the session
/// to its hold time.
#[test]
fn an_admin_down_and_a_host_that_cannot_run_bfd_leave_the_session_to_its_hold_time() {
    let now = Instant::now();
    let waiting = Check::session_up(false, true, now);
    assert!(waiting.heard(State::AdminDown).passes());
    assert!(waiting.heard(State::Down).heard(State::AdminDown).passes());
    assert!(
        Check::Failed.heard(State::AdminDown).passes(),
        "after a failure too"
    );
    assert!(
        Check::session_up(false, true, now)
            .changed(Change::Up)
            .changed(Change::Down(Why::PeerAdminDown))
            .passes(),
        "an admin down is no failure of the path"
    );
    assert!(waiting.cannot_run().passes());
    assert!(Check::Speaking.cannot_run().passes());
    assert!(Check::Failed.cannot_run().passes());
    assert!(
        Check::session_up(false, false, now).passes(),
        "a host that runs no BFD at all"
    );
}

/// Nothing passes, and nothing heard changes it, without a session.
#[test]
fn without_a_session_nothing_passes() {
    assert!(!Check::Idle.passes());
    assert_eq!(Check::Idle.heard(State::AdminDown), Check::Idle);
    assert_eq!(Check::Idle.changed(Change::Up), Check::Idle);
    assert_eq!(Check::Idle.cannot_run(), Check::Idle);
}
