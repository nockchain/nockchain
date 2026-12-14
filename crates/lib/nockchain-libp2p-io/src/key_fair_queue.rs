use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

#[cfg(test)]
pub fn channel<K: Eq + Hash, V>() -> (Sender<K, V>, Receiver<K, V>) {
    channel_with_limits(usize::MAX, usize::MAX)
}

pub fn channel_with_limits<K: Eq + Hash, V>(
    max_total: usize,
    max_per_key: usize,
) -> (Sender<K, V>, Receiver<K, V>) {
    let (key_sender, key_receiver) = mpsc::unbounded_channel();
    let enqueued = Arc::new(Mutex::new(QueueState {
        values: HashMap::new(),
        total_len: 0,
    }));
    let limits = QueueLimits {
        max_total,
        max_per_key,
    };
    let sender = Sender {
        enqueued: enqueued.clone(),
        key_sender: key_sender.clone(),
        limits,
    };
    let receiver = Receiver {
        enqueued,
        key_receiver,
        key_sender,
    };
    (sender, receiver)
}

struct QueueState<K, V> {
    values: HashMap<K, VecDeque<V>>,
    total_len: usize,
}

fn lock_queue_state<K, V>(state: &Mutex<QueueState<K, V>>) -> MutexGuard<'_, QueueState<K, V>> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            guard.total_len = guard
                .values
                .values()
                .fold(0usize, |total, queue| total.saturating_add(queue.len()));
            state.clear_poison();
            guard
        }
    }
}

#[derive(Clone, Copy)]
struct QueueLimits {
    max_total: usize,
    max_per_key: usize,
}

pub struct Sender<K, V> {
    enqueued: Arc<Mutex<QueueState<K, V>>>,
    key_sender: mpsc::UnboundedSender<K>,
    limits: QueueLimits,
}

impl<K, V> Clone for Sender<K, V> {
    fn clone(&self) -> Self {
        Sender {
            enqueued: self.enqueued.clone(),
            key_sender: self.key_sender.clone(),
            limits: self.limits,
        }
    }
}

pub struct Receiver<K, V> {
    enqueued: Arc<Mutex<QueueState<K, V>>>,
    key_receiver: mpsc::UnboundedReceiver<K>,
    key_sender: mpsc::UnboundedSender<K>,
}

impl<K: Eq + Hash + Clone, V> Sender<K, V> {
    pub fn send(&self, key: K, value: V) -> Result<(), TrySendError<V>> {
        self.send_reserving(key, value, 0)
    }

    /// Leave `reserve` slots free under both the global and per-key limits.
    pub fn send_reserving(&self, key: K, value: V, reserve: usize) -> Result<(), TrySendError<V>> {
        let mut enqueued = lock_queue_state(&self.enqueued);
        if self.key_sender.is_closed() {
            return Err(TrySendError::Closed(value));
        }
        let max_per_key = self.limits.max_per_key.saturating_sub(reserve);
        if enqueued.total_len >= self.limits.max_total.saturating_sub(reserve) || max_per_key == 0 {
            return Err(TrySendError::Full(value));
        }
        match enqueued.values.entry(key) {
            Entry::Occupied(mut entry) => {
                if entry.get().len() >= max_per_key {
                    return Err(TrySendError::Full(value));
                }
                entry.get_mut().push_back(value);
            }
            Entry::Vacant(entry) => {
                // Publish the key under the same lock as its first value. If the
                // receiver has gone away, return the unscheduled value intact.
                if self.key_sender.send(entry.key().clone()).is_err() {
                    return Err(TrySendError::Closed(value));
                }
                entry.insert(VecDeque::new()).push_back(value);
            }
        }
        enqueued.total_len += 1;
        Ok(())
    }
}

impl<K: Eq + Hash + Clone, V> Receiver<K, V> {
    pub async fn recv(&mut self) -> Option<(K, V)> {
        loop {
            let key = self.key_receiver.recv().await?;
            let (value, has_more) = {
                let mut enqueued = lock_queue_state(&self.enqueued);
                let Some(queue) = enqueued.values.get_mut(&key) else {
                    continue;
                };
                let Some(value) = queue.pop_front() else {
                    enqueued.values.remove(&key);
                    continue;
                };
                let has_more = !queue.is_empty();
                if !has_more {
                    enqueued.values.remove(&key);
                }
                enqueued.total_len = enqueued.total_len.saturating_sub(1);
                (value, has_more)
            };

            if has_more {
                let _ = self.key_sender.send(key.clone());
            }

            return Some((key, value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{channel, channel_with_limits, TrySendError};

    #[tokio::test]
    async fn preserves_multiple_values_for_same_key() {
        let (sender, mut receiver) = channel::<u8, u8>();

        sender.send(7, 1).expect("first send should succeed");
        sender.send(7, 2).expect("second send should succeed");

        assert_eq!(receiver.recv().await, Some((7, 1)));
        assert_eq!(receiver.recv().await, Some((7, 2)));
    }

    #[tokio::test]
    async fn round_robins_pending_keys() {
        let (sender, mut receiver) = channel::<u8, u8>();

        sender.send(1, 10).expect("first send should succeed");
        sender.send(1, 11).expect("second send should succeed");
        sender.send(2, 20).expect("third send should succeed");

        assert_eq!(receiver.recv().await, Some((1, 10)));
        assert_eq!(receiver.recv().await, Some((2, 20)));
        assert_eq!(receiver.recv().await, Some((1, 11)));
    }

    #[tokio::test]
    async fn recovers_after_queue_state_lock_is_poisoned() {
        let (sender, mut receiver) = channel::<u8, u8>();
        let state = sender.enqueued.clone();
        let poisoner = std::thread::spawn(move || {
            let _guard = state.lock().expect("fresh lock should be available");
            panic!("poison queue state");
        });
        assert!(poisoner.join().is_err());

        sender
            .send(7, 11)
            .expect("poisoned queue state should recover");
        assert_eq!(receiver.recv().await, Some((7, 11)));
    }

    #[tokio::test]
    async fn bounded_channel_rejects_per_key_overflow() {
        let (sender, mut receiver) = channel_with_limits::<u8, u8>(4, 1);

        sender.send(1, 10).expect("first send should fit");
        assert!(matches!(sender.send(1, 11), Err(TrySendError::Full(11))));
        assert_eq!(receiver.recv().await, Some((1, 10)));
    }

    #[tokio::test]
    async fn bounded_channel_rejects_total_overflow() {
        let (sender, mut receiver) = channel_with_limits::<u8, u8>(2, 2);

        sender.send(1, 10).expect("first send should fit");
        sender.send(2, 20).expect("second send should fit");
        assert!(matches!(sender.send(3, 30), Err(TrySendError::Full(30))));
        assert_eq!(receiver.recv().await, Some((1, 10)));
        sender.send(3, 30).expect("space freed after recv");
    }
}
