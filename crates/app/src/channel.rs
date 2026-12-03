//! The window's end of a worker event stream, and the run ids that tag it.
//!
//! Every background worker in the app reports the same way: a thread produces
//! events, the screen folds them into state. The screen's end is one receiver
//! behind an async mutex — `use_hook` needs a `Clone` value and an
//! `UnboundedReceiver` is not one, so cloning shares the one receiver instead of
//! forking it. The store screen's probes and syncs, the install queue, the
//! terminal and the store-tools fetcher all report through this one primitive
//! rather than each carrying its own copy of the shape.
//!
//! A worker whose runs can overlap tags every event with a run id
//! ([`RunEvent`]), so a late report from a sheet the user closed cannot colour
//! the one they opened afterwards. One counter ([`next_run`]) hands out those
//! ids for every kind of run, so two runs can never collide on an id.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt as _;
use futures_util::lock::Mutex as AsyncMutex;

/// The render-side end of a worker event channel.
///
/// One channel belongs to a screen: the parts that start work hold a
/// [`sender`](Self::sender), while a single drain future owns the receiver and
/// folds each report into state. Cloning shares that one receiver behind the
/// mutex, so a second holder cannot steal events from the drain.
pub struct Channel<T> {
    sender: UnboundedSender<T>,
    receiver: Rc<AsyncMutex<Option<UnboundedReceiver<T>>>>,
}

impl<T> Clone for Channel<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            receiver: Rc::clone(&self.receiver),
        }
    }
}

impl<T> Channel<T> {
    pub fn new() -> Self {
        let (sender, receiver) = unbounded();
        Self {
            sender,
            receiver: Rc::new(AsyncMutex::new(Some(receiver))),
        }
    }

    /// A sender for the parts that start work on a thread.
    pub fn sender(&self) -> UnboundedSender<T> {
        self.sender.clone()
    }

    /// Wait for the next worker report; `None` once the channel closes.
    pub async fn next(&self) -> Option<T> {
        let mut slot = self.receiver.lock().await;
        let receiver = slot.as_mut()?;
        receiver.next().await
    }
}

impl<T> Default for Channel<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// A worker report tagged with the id of the run it belongs to.
///
/// The id rides on every event so a report from a run the user abandoned cannot
/// be folded into the one they started afterwards. A consumer's state carries
/// its own id and drops any report whose [`run`](Self::run) differs.
pub trait RunEvent {
    /// The run this report belongs to.
    fn run(&self) -> u64;
}

/// The id the next run should use.
///
/// One counter for every kind of run in the app, so two runs can never collide
/// on an id — and a change to how ids are handed out happens once.
static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

/// The id the next run should use.
pub fn next_run() -> u64 {
    NEXT_RUN.fetch_add(1, Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_ids_are_unique_and_increasing() {
        let first = next_run();
        let second = next_run();
        assert!(second > first, "each run gets a fresh, later id");
    }

    #[tokio::test]
    async fn cloned_handles_drain_one_shared_receiver_in_order() {
        let channel = Channel::<u32>::new();
        let sender = channel.sender();
        sender.unbounded_send(1).unwrap();
        sender.unbounded_send(2).unwrap();

        // A clone is the same end of the same channel: the two handles see one
        // ordered stream rather than each holding half of it.
        assert_eq!(channel.clone().next().await, Some(1));
        assert_eq!(channel.next().await, Some(2));
    }
}
