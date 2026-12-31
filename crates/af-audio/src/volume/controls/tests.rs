use super::*;

fn app(id: &str) -> Application {
    Application::Package { id: id.into() }
}

#[test]
fn mute_replaces_delayed_volume_and_dispatches_immediately() {
    let mut controls = Controls::default();
    let a = app("A");
    let old = controls
        .schedule(
            a.clone(),
            1,
            Change::Volume { percent: 5 },
            Timing::Debounced,
            0,
        )
        .unwrap();
    assert!(controls.take_due(99).is_empty());
    let mute = controls
        .schedule(a, 1, Change::Mute { muted: true }, Timing::Debounced, 99)
        .unwrap();
    let due = controls.take_due(99);
    assert_eq!(
        due,
        [Apply {
            ticket: mute.clone(),
            change: Change::Mute { muted: true }
        }]
    );
    assert!(!controls.is_current(&old));
    assert!(controls.complete(&mute));
    assert!(controls.take_due(100).is_empty());
}

#[test]
fn newer_requests_wait_for_the_same_application_and_allow_others() {
    let mut controls = Controls::default();
    let a = app("A");
    let b = app("B");
    let old = controls
        .schedule(
            a.clone(),
            1,
            Change::Volume { percent: 5 },
            Timing::Immediate,
            0,
        )
        .unwrap();
    assert_eq!(controls.take_due(0)[0].ticket, old);
    let latest = controls
        .schedule(a, 2, Change::Mute { muted: true }, Timing::Immediate, 10)
        .unwrap();
    let other = controls
        .schedule(b, 1, Change::Volume { percent: 50 }, Timing::Immediate, 10)
        .unwrap();
    assert!(!controls.is_current(&old));
    assert_eq!(controls.take_due(10)[0].ticket, other);
    assert!(!controls.complete(&old));
    assert_eq!(controls.take_due(10)[0].ticket, latest);
    assert!(controls.complete(&latest));
    assert!(controls.complete(&other));
}

#[test]
fn cancelling_a_replacement_does_not_restore_an_old_write() {
    let mut controls = Controls::default();
    let a = app("A");
    let old = controls
        .schedule(
            a.clone(),
            1,
            Change::Volume { percent: 20 },
            Timing::Immediate,
            0,
        )
        .unwrap();
    controls.take_due(0);
    controls.schedule(
        a.clone(),
        2,
        Change::Mute { muted: true },
        Timing::Immediate,
        0,
    );
    controls.cancel_owner(2);
    assert!(!controls.is_current(&old));
    assert!(!controls.complete(&old));
    assert!(controls.take_due(100).is_empty());
    let delayed = controls
        .schedule(
            a.clone(),
            1,
            Change::Volume { percent: 42 },
            Timing::Debounced,
            100,
        )
        .unwrap();
    assert!(controls.take_due(199).is_empty());
    assert_eq!(controls.take_due(200)[0].ticket, delayed);
    controls.stop();
    controls.stop();
    assert!(!controls.is_current(&delayed));
    assert!(!controls.complete(&delayed));
    assert!(
        controls
            .schedule(a, 1, Change::Mute { muted: true }, Timing::Immediate, 200)
            .is_none()
    );
}
