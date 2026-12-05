//! A shared priority queue for background work whose order the UI thread decides.
//!
//! Background workers must always start whatever the viewport shows *right now*. A bounded FIFO
//! channel cannot do that: once a scroll burst is enqueued, a visible tile waits behind every one
//! of those requests and nothing can be reordered or dropped. This queue is shared (`Arc`) by the
//! producer and the consumers, so up to the instant a worker pops an entry the UI can:
//!
//! - **promote** it (it is on screen now),
//! - **demote** it (it is off screen, so it must not compete with the viewport),
//! - **drop** it (it is too far away to matter; it will be re-requested if it comes back).
//!
//! Ordering is `(priority, sequence)`: the lowest priority is served first, and the sequence
//! keeps equal priorities FIFO so a settled screen still fills top-to-bottom.
//!
//! Wakes are coalesced through a capacity-1 channel: a consumer that finds the queue empty parks
//! on it, and every submit leaves at most one token, so a scroll burst cannot queue wake-ups.

use crossbeam_channel::{Receiver, Sender};
use hashbrown::HashMap;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a consumer parks before re-checking the queue on its own.
///
/// This only bounds how long a shutdown takes to be noticed; work itself always wakes a parked
/// consumer immediately through the coalescing channel.
pub(crate) const WORK_QUEUE_PARK_POLL: Duration = Duration::from_millis(250);

/// What a [`WorkQueue::rekey`] pass did.
pub(crate) struct RekeyOutcome<K> {
    /// Keys removed because the callback returned `None`.
    pub(crate) dropped: Vec<K>,
    /// Entries whose priority actually changed.
    pub(crate) rekeyed: usize,
}

/// One entry as a consumer sees it: the priority it was queued at, and its payload.
///
/// The queue is the only authority on priority (the UI re-keys entries while they wait), so a
/// consumer reads it here instead of trusting a copy carried inside the payload.
pub(crate) struct Scheduled<T> {
    pub(crate) priority: i32,
    pub(crate) item: T,
}

/// Snapshot of the queue counters, for the diagnostics overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueueStats {
    pub(crate) queued: usize,
    /// Entries dropped by a demotion/drop pass since the queue was created.
    pub(crate) dropped: u64,
    /// Entries whose priority was rewritten since the queue was created.
    pub(crate) rekeyed: u64,
}

struct Slot<T> {
    priority: i32,
    seq: u64,
    /// Last time the producer said it wanted this entry. A demotion pass reads it to tell
    /// "still on screen" from "left behind".
    touched_at: Instant,
    item: T,
}

struct QueueState<K, T> {
    /// `(priority, seq) -> key`, ordered so the first entry is the next one to serve.
    order: BTreeMap<(i32, u64), K>,
    slots: HashMap<K, Slot<T>>,
    next_seq: u64,
    dropped: u64,
    rekeyed: u64,
}

/// Shared priority queue of `T` keyed by `K`. See the module docs for the ordering contract.
pub(crate) struct WorkQueue<K, T> {
    inner: Mutex<QueueState<K, T>>,
    wake_tx: Sender<()>,
}

impl<K, T> WorkQueue<K, T>
where
    K: Clone + Eq + Hash,
{
    /// Create a queue together with the wake receiver its consumers park on.
    pub(crate) fn new() -> (Arc<Self>, Receiver<()>) {
        let (wake_tx, wake_rx) = crossbeam_channel::bounded::<()>(1);
        (
            Arc::new(Self {
                inner: Mutex::new(QueueState {
                    order: BTreeMap::new(),
                    slots: HashMap::new(),
                    next_seq: 0,
                    dropped: 0,
                    rekeyed: 0,
                }),
                wake_tx,
            }),
            wake_rx,
        )
    }

    /// Insert `item` under `key`, or re-key the entry that is already queued for it.
    ///
    /// `merge` receives the queued payload and the freshly built one when the key is already
    /// pending, so a re-request can keep the sharper target side instead of queueing a second
    /// decode of the same file. The entry keeps its original sequence number: a repeated request
    /// must not jump ahead of equally urgent work that has waited longer.
    ///
    /// Returns `true` when the entry is new, `false` when an existing one was re-keyed/merged.
    pub(crate) fn submit(
        &self,
        key: K,
        priority: i32,
        item: T,
        merge: impl FnOnce(&mut T, T),
    ) -> bool {
        let is_new = {
            let mut state = self.inner.lock();
            let state = &mut *state;

            if let Some(slot) = state.slots.get_mut(&key) {
                let previous = (slot.priority, slot.seq);
                slot.touched_at = Instant::now();
                merge(&mut slot.item, item);
                if previous.0 != priority {
                    slot.priority = priority;
                    state.order.remove(&previous);
                    state.order.insert((priority, slot.seq), key.clone());
                }
                false
            } else {
                let seq = state.next_seq;
                state.next_seq = seq.wrapping_add(1);
                state.order.insert((priority, seq), key.clone());
                state.slots.insert(
                    key,
                    Slot {
                        priority,
                        seq,
                        touched_at: Instant::now(),
                        item,
                    },
                );
                true
            }
        };

        self.wake();
        is_new
    }

    /// True when `key` is queued and has not been handed to a worker yet.
    pub(crate) fn contains(&self, key: &K) -> bool {
        self.inner.lock().slots.contains_key(key)
    }

    /// Re-key and re-touch an entry that is already queued, without replacing its payload.
    ///
    /// This is the "still on screen" signal for a consumer that paints an item every frame but
    /// must not queue new work for it: the demotion pass reads the touch time to tell a visible
    /// item from one the viewport left behind. Returns `false` when the key is not queued.
    pub(crate) fn touch(&self, key: &K, priority: i32) -> bool {
        let mut state = self.inner.lock();
        let state = &mut *state;
        let Some(slot) = state.slots.get_mut(key) else {
            return false;
        };
        let previous = (slot.priority, slot.seq);
        slot.touched_at = Instant::now();
        if previous.0 != priority {
            slot.priority = priority;
            state.order.remove(&previous);
            state.order.insert((priority, slot.seq), key.clone());
        }
        true
    }

    /// Pop the single highest-priority (lowest numeric priority) entry, if any.
    pub(crate) fn pop_one(&self) -> Option<Scheduled<T>> {
        let mut state = self.inner.lock();
        let state = &mut *state;

        while let Some(first) = state.order.keys().next().copied() {
            let Some(key) = state.order.remove(&first) else {
                break;
            };
            if let Some(slot) = state.slots.remove(&key) {
                return Some(Scheduled {
                    priority: slot.priority,
                    item: slot.item,
                });
            }
        }

        None
    }

    /// True when at least one queued entry has priority strictly below `threshold`.
    pub(crate) fn has_priority_below(&self, threshold: i32) -> bool {
        self.inner
            .lock()
            .order
            .keys()
            .next()
            .is_some_and(|(priority, _)| *priority < threshold)
    }

    /// Pop up to `max` entries, lowest priority first. Empty when nothing is queued.
    pub(crate) fn pop_batch(&self, max: usize) -> Vec<Scheduled<T>> {
        if max == 0 {
            return Vec::new();
        }

        let mut state = self.inner.lock();
        let state = &mut *state;
        let mut out = Vec::with_capacity(max.min(state.order.len()));

        while out.len() < max {
            let Some(first) = state.order.keys().next().copied() else {
                break;
            };
            let Some(key) = state.order.remove(&first) else {
                break;
            };
            let Some(slot) = state.slots.remove(&key) else {
                continue;
            };
            out.push(Scheduled {
                priority: slot.priority,
                item: slot.item,
            });
        }

        out
    }

    /// Re-key every queued entry from `f`, which returns the new priority or `None` to drop it.
    ///
    /// One lock, one pass: this is the screen-priority heartbeat, so it has to stay cheap enough
    /// to run on the frame path.
    pub(crate) fn rekey<F>(&self, mut f: F) -> RekeyOutcome<K>
    where
        F: FnMut(&K, i32, Instant) -> Option<i32>,
    {
        let mut state = self.inner.lock();
        let state = &mut *state;

        let mut changes: Vec<(K, i32)> = Vec::new();
        let mut dropped: Vec<K> = Vec::new();
        for (key, slot) in state.slots.iter() {
            match f(key, slot.priority, slot.touched_at) {
                None => dropped.push(key.clone()),
                Some(priority) if priority != slot.priority => {
                    changes.push((key.clone(), priority));
                }
                Some(_) => {}
            }
        }

        for (key, priority) in changes.iter() {
            if let Some(slot) = state.slots.get_mut(key) {
                state.order.remove(&(slot.priority, slot.seq));
                slot.priority = *priority;
                state.order.insert((*priority, slot.seq), key.clone());
            }
        }

        for key in dropped.iter() {
            if let Some(slot) = state.slots.remove(key) {
                state.order.remove(&(slot.priority, slot.seq));
            }
        }

        state.rekeyed = state.rekeyed.saturating_add(changes.len() as u64);
        state.dropped = state.dropped.saturating_add(dropped.len() as u64);

        RekeyOutcome {
            dropped,
            rekeyed: changes.len(),
        }
    }

    /// Drop the lowest-priority entries until at most `max` remain; returns what was dropped.
    ///
    /// This is the hard bound that keeps a scroll burst from growing the queue without limit:
    /// the entries it removes are exactly the ones the screen is furthest from.
    pub(crate) fn trim_to(&self, max: usize) -> Vec<K> {
        let mut state = self.inner.lock();
        let state = &mut *state;
        let mut dropped = Vec::new();

        while state.order.len() > max {
            let Some(worst) = state.order.keys().next_back().copied() else {
                break;
            };
            let Some(key) = state.order.remove(&worst) else {
                break;
            };
            state.slots.remove(&key);
            dropped.push(key);
        }

        state.dropped = state.dropped.saturating_add(dropped.len() as u64);
        dropped
    }

    /// Drop every queued entry.
    pub(crate) fn clear(&self) {
        let mut state = self.inner.lock();
        state.order.clear();
        state.slots.clear();
    }

    /// Every queued payload, in the order it would be served. Test seam; drains the queue.
    #[cfg(test)]
    pub(crate) fn drain(&self) -> Vec<Scheduled<T>> {
        let len = self.len();
        self.pop_batch(len)
    }

    /// Every queued payload in service order without removing it. Test seam.
    #[cfg(test)]
    pub(crate) fn peek(&self) -> Vec<Scheduled<T>>
    where
        T: Clone,
    {
        let state = self.inner.lock();
        state
            .order
            .values()
            .filter_map(|key| {
                state.slots.get(key).map(|slot| Scheduled {
                    priority: slot.priority,
                    item: slot.item.clone(),
                })
            })
            .collect()
    }

    pub(crate) fn len(&self) -> usize {
        self.inner.lock().order.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.inner.lock().order.is_empty()
    }

    pub(crate) fn stats(&self) -> QueueStats {
        let state = self.inner.lock();
        QueueStats {
            queued: state.order.len(),
            dropped: state.dropped,
            rekeyed: state.rekeyed,
        }
    }

    /// Wake one parked consumer. A full channel already holds a pending wake-up, so a refused
    /// send is the coalescing we want.
    pub(crate) fn wake(&self) {
        let _ = self.wake_tx.try_send(());
    }

    /// Hand a parked consumer a token when more work is still queued: a consumer that only pops
    /// one item at a time must not leave its peers asleep next to a non-empty queue.
    pub(crate) fn wake_if_pending(&self) {
        if !self.is_empty() {
            self.wake();
        }
    }
}

/// Park a consumer until work is submitted or the poll interval elapses.
/// `false` means every producer is gone and the consumer should exit.
///
/// Tokens are drained only *after* waking, never before: a submit that lands between the
/// caller's empty-queue check and this wait must still wake it, and draining first would swallow
/// that token and leave the work parked for the whole poll interval.
pub(crate) fn park_for_work(wake_rx: &Receiver<()>) -> bool {
    match wake_rx.recv_timeout(WORK_QUEUE_PARK_POLL) {
        Ok(()) => {
            // A burst coalesces into at most one token, but clear any leftovers so the consumer
            // does not spin through them before looking at the queue.
            while wake_rx.try_recv().is_ok() {}
            true
        }
        Err(crossbeam_channel::RecvTimeoutError::Timeout) => true,
        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> Arc<WorkQueue<usize, i32>> {
        WorkQueue::new().0
    }

    #[test]
    fn pops_lowest_priority_first_and_keeps_equal_priorities_fifo() {
        let queue = queue();
        queue.submit(1, 10, 1, |_, _| {});
        queue.submit(2, 0, 2, |_, _| {});
        queue.submit(3, 10, 3, |_, _| {});

        let popped: Vec<i32> = queue
            .pop_batch(3)
            .into_iter()
            .map(|entry| entry.item)
            .collect();
        assert_eq!(popped, vec![2, 1, 3]);
        assert!(queue.is_empty());
    }

    #[test]
    fn re_request_merges_and_keeps_the_original_sequence() {
        let queue = queue();
        queue.submit(7, 10, 10, |_, _| {});
        queue.submit(8, 10, 10, |_, _| {});
        let merged = queue.submit(7, 10, 99, |existing, new| *existing += new);

        assert!(!merged, "an existing entry is re-keyed, never duplicated");
        assert_eq!(queue.len(), 2);
        let popped: Vec<i32> = queue
            .pop_batch(2)
            .into_iter()
            .map(|entry| entry.item)
            .collect();
        assert_eq!(popped, vec![109, 10]);
    }

    #[test]
    fn rekey_promotes_demotes_and_drops_in_one_pass() {
        let queue = queue();
        queue.submit(1, 100, 1, |_, _| {});
        queue.submit(2, 200, 2, |_, _| {});
        queue.submit(3, 300, 3, |_, _| {});

        let outcome = queue.rekey(|key, _, _| match key {
            1 => Some(-1),
            2 => None,
            _ => Some(300),
        });

        assert_eq!(outcome.dropped, vec![2]);
        assert_eq!(outcome.rekeyed, 1);
        let popped: Vec<i32> = queue
            .pop_batch(8)
            .into_iter()
            .map(|entry| entry.item)
            .collect();
        assert_eq!(popped, vec![1, 3]);
    }

    #[test]
    fn trim_to_drops_the_furthest_entries_only() {
        let queue = queue();
        for key in 0..10 {
            queue.submit(key, key as i32, key as i32, |_, _| {});
        }

        let dropped = queue.trim_to(4);
        assert_eq!(dropped, vec![9, 8, 7, 6, 5, 4]);
        let kept: Vec<i32> = queue
            .pop_batch(8)
            .into_iter()
            .map(|entry| entry.item)
            .collect();
        assert_eq!(kept, vec![0, 1, 2, 3]);
    }

    #[test]
    fn touch_promotes_without_replacing_the_payload() {
        let queue = queue();
        queue.submit(7, 500, 7, |_, _| {});
        assert!(queue.touch(&7, -1));
        assert!(!queue.touch(&8, -1));
        let popped = queue.pop_batch(1);
        assert_eq!(popped[0].priority, -1);
        assert_eq!(popped[0].item, 7);
    }

    #[test]
    fn contains_tracks_the_queue() {
        let queue = queue();
        queue.submit(4, 0, 4, |_, _| {});
        assert!(queue.contains(&4));
        assert!(!queue.contains(&5));
        let _ = queue.pop_batch(1);
        assert!(!queue.contains(&4));
        assert!(queue.is_empty());
    }
}
