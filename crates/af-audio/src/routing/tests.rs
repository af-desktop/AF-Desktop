use super::*;

fn process(pid: u32, started_at_100ns: u64) -> Process {
    Process {
        pid,
        started_at_100ns,
        executable: Some(r"C:\Apps\Player.exe".into()),
        package: None,
    }
}

#[test]
fn route_reset_covers_every_process_and_rejects_a_reused_pid() {
    let a = process(1, 2);
    let b = process(3, 4);
    let expected = [a.clone(), b];
    let writes = plan(
        &expected,
        &expected,
        Direction::Input,
        &Choice::FollowDefault,
    )
    .unwrap();
    assert_eq!(writes.len(), 6);
    assert!(
        writes
            .iter()
            .all(|write| write.direction == Direction::Input && write.endpoint.is_none())
    );
    assert_eq!(
        writes
            .iter()
            .take(3)
            .map(|write| write.role)
            .collect::<Vec<_>>(),
        Role::ALL
    );
    let recycled = [a, process(3, 9)];
    assert_eq!(
        plan(
            &expected,
            &recycled,
            Direction::Input,
            &Choice::FollowDefault
        ),
        Err(Status::Unavailable)
    );
}

#[test]
fn route_readback_detects_mixed_roles_and_requires_the_current_process() {
    let a = process(7, 4);
    let mut observed: Vec<_> = Role::ALL
        .into_iter()
        .map(|role| Observation {
            process: a.clone(),
            role,
            endpoint: Some("device".into()),
        })
        .collect();
    observed[1].endpoint = Some("DEVICE".into());
    let expected = [a];
    assert_eq!(
        summarize(&expected, &observed),
        Ok(Route::Endpoint {
            id: "device".into()
        })
    );
    observed[1].endpoint = None;
    assert_eq!(summarize(&expected, &observed), Ok(Route::Mixed));
    observed[1].process.started_at_100ns += 1;
    assert_eq!(summarize(&expected, &observed), Err(Status::Unavailable));
}
