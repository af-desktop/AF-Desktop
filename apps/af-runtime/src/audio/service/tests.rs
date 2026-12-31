use std::sync::mpsc;

use super::*;

#[test]
fn only_the_last_complete_inventory_is_reused_after_failure() {
    let mut cache = None;
    let result = |state, items| Ok(Snapshot { state, items });
    let read = refresh(&mut cache, result(ReadState::Complete, vec![1, 2])).unwrap();
    assert_eq!(read.state, ReadState::Complete);
    let partial = refresh(&mut cache, result(ReadState::Partial, vec![2])).unwrap();
    assert_eq!(partial.items, [2]);
    let stale = refresh(&mut cache, Err(Failure::Unavailable("test".into()))).unwrap();
    assert_eq!(stale.state, ReadState::Stale);
    assert_eq!(stale.items, [1, 2]);
    let empty = refresh(&mut cache, result(ReadState::Complete, Vec::new())).unwrap();
    assert_eq!(empty.state, ReadState::Complete);
    assert!(empty.items.is_empty());
}

#[tokio::test]
async fn timed_out_scan_keeps_its_slot_until_the_native_call_returns() {
    let slot = Arc::new(Semaphore::new(1));
    let (release, blocked) = mpsc::channel();
    let (started, running) = tokio::sync::oneshot::channel();
    let (reported, cancellation) = tokio::sync::oneshot::channel();
    let task_slot = Arc::clone(&slot);
    let scan_job = tokio::spawn(async move {
        work(&task_slot, Duration::from_millis(100), move |cancelled| {
            let _ = started.send(());
            let _ = blocked.recv();
            let _ = reported.send(cancelled.load(Ordering::Acquire));
            Ok(7)
        })
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), running)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        scan_job.await.unwrap(),
        Err(Failure::Unavailable(_))
    ));
    assert_eq!(slot.available_permits(), 0);
    assert!(matches!(
        work(&slot, Duration::from_secs(1), |_| Ok(8)).await,
        Err(Failure::Unavailable(_))
    ));
    release.send(()).unwrap();
    assert!(cancellation.await.unwrap());
    let returned = tokio::time::timeout(Duration::from_secs(2), slot.acquire())
        .await
        .unwrap()
        .unwrap();
    drop(returned);
    assert_eq!(
        work(&slot, Duration::from_secs(1), |_| Ok(9))
            .await
            .unwrap(),
        9
    );
}

#[tokio::test]
async fn work_queues_for_brief_slot_contention_and_fails_past_wait_budget() {
    let slot = Arc::new(Semaphore::new(1));
    let held = Arc::clone(&slot).try_acquire_owned().unwrap();
    let task_slot = Arc::clone(&slot);
    let queued = tokio::spawn(async move {
        let expected = 42;
        work(&task_slot, READ_TIMEOUT, move |_| Ok(expected)).await
    });
    tokio::task::yield_now().await;
    assert!(!queued.is_finished());
    tokio::time::sleep(Duration::from_millis(40)).await;
    drop(held);
    assert_eq!(queued.await.unwrap().unwrap(), 42);

    let _held = Arc::clone(&slot).try_acquire_owned().unwrap();
    let short_budget = Duration::from_millis(40);
    let error = work(&slot, short_budget, |_| Ok(99)).await.unwrap_err();
    assert!(matches!(error, Failure::Unavailable(_)));
    assert_eq!(error.problem().message, "Core Audio worker is busy");

    let error = work(&slot, READ_TIMEOUT, |_| Ok(100)).await.unwrap_err();
    assert!(matches!(error, Failure::Unavailable(_)));
    assert_eq!(error.problem().message, "Core Audio worker is busy");
}
