use std::time::Duration;

use tokio::time::Instant;

const HIDDEN_DELAY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct Visibility {
    visible: bool,
    deadline: Option<Instant>,
    pruned: bool,
}

impl Visibility {
    pub fn observe(&mut self, visible: bool, host_expiry: Duration, now: Instant) {
        self.visible = visible;
        if visible {
            self.pruned = false;
            self.deadline = Some(now + host_expiry + HIDDEN_DELAY);
        } else if !self.pruned {
            let hidden = now + HIDDEN_DELAY;
            self.deadline = Some(
                self.deadline
                    .map_or(hidden, |deadline| deadline.min(hidden)),
            );
        }
    }

    pub fn any_visible(&self) -> bool {
        self.visible
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn mark_pruned(&mut self) {
        self.visible = false;
        self.deadline = None;
        self.pruned = true;
    }
}

#[cfg(test)]
#[test]
fn visibility_resets_pruning_and_ignores_repeated_hidden_snapshots() {
    let mut visibility = Visibility::default();
    assert!(!visibility.any_visible());
    let now = Instant::now();
    let expiry = Duration::from_millis(1500);
    visibility.observe(true, expiry, now);
    assert!(visibility.any_visible());
    assert_eq!(visibility.deadline(), Some(now + expiry + HIDDEN_DELAY));
    visibility.observe(false, expiry, now);
    assert!(!visibility.any_visible());
    assert_eq!(visibility.deadline(), Some(now + HIDDEN_DELAY));
    visibility.observe(false, expiry, now + Duration::from_secs(1));
    assert_eq!(visibility.deadline(), Some(now + HIDDEN_DELAY));
    visibility.mark_pruned();
    assert!(!visibility.any_visible());
    visibility.observe(false, expiry, now + HIDDEN_DELAY);
    assert_eq!(visibility.deadline(), None);
    visibility.observe(true, expiry, now + HIDDEN_DELAY);
    assert!(visibility.any_visible());
    assert_eq!(visibility.deadline(), Some(now + expiry + HIDDEN_DELAY * 2));
    visibility.mark_pruned();
    assert!(!visibility.any_visible());
}
