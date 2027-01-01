use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};

#[derive(Default)]
pub(crate) struct Subscribers(Vec<Sender<()>>);

impl Subscribers {
    pub(crate) fn subscribe(&mut self) -> Receiver<()> {
        let (tx, rx) = bounded(1);
        self.0.push(tx);
        rx
    }

    pub(crate) fn notify(&mut self) {
        self.0
            .retain(|tx| !matches!(tx.try_send(()), Err(TrySendError::Disconnected(_))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::TryRecvError;

    #[test]
    fn notifications_coalesce() {
        let mut subscribers = Subscribers::default();
        let rx = subscribers.subscribe();

        subscribers.notify();
        subscribers.notify();

        assert_eq!(rx.try_recv(), Ok(()));
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn listeners_drain_and_rearm_independently() {
        let mut subscribers = Subscribers::default();
        let first = subscribers.subscribe();
        let second = subscribers.subscribe();

        subscribers.notify();
        assert_eq!(first.try_recv(), Ok(()));
        assert_eq!(first.try_recv(), Err(TryRecvError::Empty));

        subscribers.notify();
        assert_eq!(second.try_recv(), Ok(()));
        assert_eq!(second.try_recv(), Err(TryRecvError::Empty));

        subscribers.notify();
        assert_eq!(first.try_recv(), Ok(()));
        assert_eq!(second.try_recv(), Ok(()));
        assert_eq!(first.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn notify_prunes_disconnected_listeners() {
        let mut subscribers = Subscribers::default();
        let dead = subscribers.subscribe();
        let live = subscribers.subscribe();
        subscribers.notify();
        drop(dead);

        subscribers.notify();

        assert_eq!(subscribers.0.len(), 1);
        assert_eq!(live.try_recv(), Ok(()));
        assert_eq!(live.try_recv(), Err(TryRecvError::Empty));
    }
}
