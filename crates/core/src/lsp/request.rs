use super::*;
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

type Wake = Arc<Mutex<Option<Waker>>>;

#[must_use = "dropping a request cancels it"]
pub struct LspRequest<T> {
    rx: Receiver<Result<T>>,
    waker: Wake,
    pub(super) cancelled: Arc<AtomicBool>,
    wake: Sender<()>,
}

pub(super) struct ReplySender<T> {
    tx: Option<Sender<Result<T>>>,
    waker: Wake,
}

pub(super) fn pair<T>(wake: Sender<()>) -> (LspRequest<T>, ReplySender<T>) {
    let (tx, rx) = bounded(1);
    let waker = Wake::default();
    (
        LspRequest {
            rx,
            waker: waker.clone(),
            cancelled: Arc::default(),
            wake,
        },
        ReplySender {
            tx: Some(tx),
            waker,
        },
    )
}

impl<T> ReplySender<T> {
    pub fn send(self, value: Result<T>) {
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.try_send(value);
        }
    }
}

impl<T> Drop for ReplySender<T> {
    fn drop(&mut self) {
        drop(self.tx.take());
        let waker = self.waker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(w) = waker {
            w.wake()
        }
    }
}

impl<T> LspRequest<T> {
    pub fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) {
            let _ = self.wake.try_send(());
        }
    }

    pub fn try_recv(&self) -> Option<Result<T>> {
        match self.rx.try_recv() {
            Ok(value) => Some(value),
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(_) => Some(Err(LspError::Stopped)),
        }
    }

    /// Blocking convenience for workers and tests only.
    pub fn recv_timeout(self, timeout: Duration) -> Result<T> {
        self.rx.recv_timeout(timeout).map_err(|e| {
            if e.is_timeout() {
                LspError::Timeout
            } else {
                LspError::Stopped
            }
        })?
    }
}

impl<T> Future for LspRequest<T> {
    type Output = Result<T>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut wake = self.waker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(result) = self.try_recv() {
            Poll::Ready(result)
        } else {
            *wake = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

impl<T> Drop for LspRequest<T> {
    fn drop(&mut self) {
        if !self.rx.is_full() {
            self.cancel()
        }
    }
}
