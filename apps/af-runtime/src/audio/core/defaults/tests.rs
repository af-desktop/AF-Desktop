use std::cell::Cell;

use super::*;

#[test]
fn writes_only_changed_roles_and_preserves_partial_failure() {
    let changes = [
        (Role::Console, true),
        (Role::Multimedia, false),
        (Role::Communications, false),
    ];
    let mut attempted = Vec::new();
    let status = apply_roles(
        &changes,
        || true,
        |role| {
            attempted.push(role);
            WriteResult::Failed
        },
    );
    assert_eq!(attempted, [Role::Multimedia]);
    assert_eq!(status, Status::Partial);
}

#[test]
fn cancellation_stops_later_roles_and_reports_the_first_write() {
    let current = Cell::new(true);
    let mut attempted = Vec::new();
    let status = apply_roles(
        &[(Role::Console, false), (Role::Multimedia, false)],
        || current.get(),
        |role| {
            attempted.push(role);
            current.set(false);
            WriteResult::Applied
        },
    );
    assert_eq!(attempted, [Role::Console]);
    assert_eq!(status, Status::Partial);
}
