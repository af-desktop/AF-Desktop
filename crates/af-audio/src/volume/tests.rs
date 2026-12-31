use super::*;

fn session() -> Session {
    Session {
        key: SessionKey {
            endpoint: "device".into(),
            instance: "session".into(),
        },
        owner: Owner::Process {
            process: Process {
                pid: 8,
                started_at_100ns: 12,
                executable: Some(r"C:\App\Player.exe".into()),
                package: None,
            },
        },
        expired: false,
        level: 0.5,
        muted: true,
        writable: true,
    }
}

#[test]
fn plans_bounded_volume_and_preserves_mute_for_zero() {
    let original = session();
    let app = original.owner.application().unwrap();
    let sessions = [original];
    let volume = plan(&sessions, &app, Change::Volume { percent: 200 });
    assert_eq!(volume[0].volume_percent, Some(100));
    assert_eq!(volume[0].muted, Some(false));
    let zero = plan(&sessions, &app, Change::Volume { percent: -4 });
    assert_eq!(zero[0].volume_percent, Some(0));
    assert_eq!(zero[0].muted, None);
}

#[test]
fn checks_endpoint_and_process_generation_before_writing() {
    let original = session();
    let app = original.owner.application().unwrap();
    let write = plan(
        std::slice::from_ref(&original),
        &app,
        Change::Mute { muted: false },
    )
    .pop()
    .unwrap();
    assert!(write.is_current(&original));
    let mut current = original;
    current.key.endpoint = "DEVICE".into();
    assert!(write.is_current(&current));
    let Owner::Process { process } = &mut current.owner else {
        unreachable!();
    };
    process.started_at_100ns += 1;
    assert!(!write.is_current(&current));
}

#[test]
fn preserves_partial_results_on_device_loss_and_cancellation() {
    use WriteResult::*;

    assert_eq!(classify(&[Disappeared], false), Status::Unavailable);
    assert_eq!(classify(&[Unchanged, Failed], false), Status::Partial);
    assert_eq!(classify(&[Applied, Disappeared], false), Status::Partial);
    assert_eq!(classify(&[Partial], false), Status::Partial);
    assert_eq!(classify(&[Applied], true), Status::Partial);
    assert_eq!(classify(&[], true), Status::Cancelled);
}

#[test]
fn ignores_unwritable_sessions_in_aggregate_and_plan() {
    let mut writable = session();
    writable.key.instance = "writable".into();
    writable.level = 0.4;
    writable.muted = false;
    writable.writable = true;

    let mut readonly = session();
    readonly.key.instance = "readonly".into();
    readonly.level = 1.0;
    readonly.muted = false;
    readonly.writable = false;

    let app = writable.owner.application().unwrap();
    let sessions = [writable, readonly];

    let agg = aggregate(&sessions);
    assert_eq!(agg.len(), 1);
    assert_eq!(agg[0].volume_percent, 40);
    assert_eq!(agg[0].session_count, 1);

    let writes = plan(&sessions, &app, Change::Volume { percent: 0 });
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].key.instance, "writable");
    assert_eq!(writes[0].volume_percent, Some(0));

    let mut after = sessions;
    after[0].level = 0.0;
    let agg_after = aggregate(&after);
    assert_eq!(agg_after.len(), 1);
    assert_eq!(agg_after[0].volume_percent, 0);
}
