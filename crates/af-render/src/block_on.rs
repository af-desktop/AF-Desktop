//! 极简标准库 `Waker + Condvar` 同步阻塞执行器，替代 `pollster`。

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Wake, Waker};

struct Signal {
    ready: Mutex<bool>,
    cvar: Condvar,
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let mut ready = self
            .ready
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *ready = true;
        self.cvar.notify_one();
    }
}

/// 在当前线程阻塞驱动单个 `Future` 直至完成。
pub fn block_on<F: Future>(future: F) -> F::Output {
    let signal = Arc::new(Signal {
        ready: Mutex::new(false),
        cvar: Condvar::new(),
    });
    let waker = Waker::from(Arc::clone(&signal));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);

    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        let mut ready = signal
            .ready
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while !*ready {
            ready = signal
                .cvar
                .wait(ready)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *ready = false;
    }
}

#[cfg(test)]
mod tests {
    use super::block_on;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn resolves_ready_and_threaded_futures() {
        assert_eq!(block_on(async { 42u32 }), 42);

        struct Delayed {
            done: Arc<AtomicBool>,
            started: bool,
        }
        impl Future for Delayed {
            type Output = &'static str;

            fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                if self.done.load(Ordering::Acquire) {
                    return Poll::Ready("ok");
                }
                if !self.started {
                    self.started = true;
                    let done = Arc::clone(&self.done);
                    let waker = cx.waker().clone();
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(10));
                        done.store(true, Ordering::Release);
                        waker.wake();
                    });
                }
                Poll::Pending
            }
        }

        let out = block_on(Delayed {
            done: Arc::new(AtomicBool::new(false)),
            started: false,
        });
        assert_eq!(out, "ok");
    }
}
