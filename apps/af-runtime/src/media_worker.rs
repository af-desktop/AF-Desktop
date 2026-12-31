//! 独立媒体适配器的单任务轮询。交换区只保留最新输入和最新完成读数。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::task::JoinHandle;

fn lock_exchange<T>(exchange: &Mutex<T>) -> MutexGuard<'_, T> {
    exchange.lock().unwrap_or_else(|poisoned| {
        af_diagnostics::warning("AF-MEDIA-001", "mutex_poisoned_recovered");
        poisoned.into_inner()
    })
}

pub(crate) struct Worker<I, O> {
    exchange: Arc<Mutex<(I, Option<O>)>>,
    stopping: Arc<AtomicBool>,
    job: JoinHandle<()>,
}

impl<I: Clone + Send + 'static, O: Send + 'static> Worker<I, O> {
    pub fn start(
        initial: I,
        interval: Duration,
        mut poll: impl FnMut(&I) -> O + Send + 'static,
    ) -> Self {
        let exchange = Arc::new(Mutex::new((initial, None)));
        let stopping = Arc::new(AtomicBool::new(false));
        let worker_exchange = Arc::clone(&exchange);
        let worker_stop = Arc::clone(&stopping);
        let job = tokio::task::spawn_blocking(move || {
            while !worker_stop.load(Ordering::Acquire) {
                let input = lock_exchange(&worker_exchange).0.clone();
                let update = poll(&input);
                if worker_stop.load(Ordering::Acquire) {
                    break;
                }
                lock_exchange(&worker_exchange).1 = Some(update);
                std::thread::sleep(interval);
            }
        });
        Self {
            exchange,
            stopping,
            job,
        }
    }

    pub fn take_latest(&self, input: I) -> Option<O> {
        let mut exchange = lock_exchange(&self.exchange);
        exchange.0 = input;
        exchange.1.take()
    }

    pub fn with_latest<T>(&self, f: impl FnOnce(Option<&O>) -> T) -> T {
        f(lock_exchange(&self.exchange).1.as_ref())
    }

    pub fn stopped(&self) -> bool {
        self.job.is_finished()
    }

    pub async fn stop(mut self) {
        self.cancel();
        let _ = (&mut self.job).await;
    }
}

impl<I, O> Worker<I, O> {
    fn cancel(&self) {
        self.stopping.store(true, Ordering::Release);
        self.job.abort();
    }
}

impl<I, O> Drop for Worker<I, O> {
    fn drop(&mut self) {
        self.cancel();
    }
}
