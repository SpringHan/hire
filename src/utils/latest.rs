//! A one-slot channel which keeps only the newest value.

use std::sync::{Arc, Condvar, Mutex};

/// A blocking handoff which replaces an unread value instead of queueing it.
///
/// Background workers such as the preview highlighter only care about the
/// most recent request, so an unbounded channel would keep every stale payload
/// alive while the worker is busy. `LatestSlot` drops the old value as soon as
/// a new one is set.
pub struct LatestSlot<T> {
    state: Arc<(Mutex<SlotState<T>>, Condvar)>,
}

impl<T> Clone for LatestSlot<T> {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
        }
    }
}

struct SlotState<T> {
    value: Option<T>,
    closed: bool,
}

impl<T> Default for LatestSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> LatestSlot<T> {
    pub fn new() -> Self {
        Self {
            state: Arc::new((
                Mutex::new(SlotState {
                    value: None,
                    closed: false,
                }),
                Condvar::new(),
            )),
        }
    }

    /// Store `value`, dropping the previous unread value. Returns false once
    /// the slot is closed.
    pub fn set(&self, value: T) -> bool {
        let (lock, ready) = &*self.state;
        let mut state = lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());

        if state.closed {
            return false
        }

        state.value = Some(value);
        ready.notify_one();

        true
    }

    /// Take the stored value if one is waiting.
    pub fn try_take(&self) -> Option<T> {
        let (lock, _ready) = &*self.state;
        let mut state = lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());

        state.value.take()
    }

    /// Block until a value is stored, or return `None` once the slot is
    /// closed.
    pub fn take(&self) -> Option<T> {
        let (lock, ready) = &*self.state;
        let mut state = lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());

        loop {
            if let Some(value) = state.value.take() {
                return Some(value)
            }

            if state.closed {
                return None
            }

            state = ready
                .wait(state)
                .unwrap_or_else(|err| err.into_inner());
        }
    }

    /// Drop any waiting value and make later `set` calls fail.
    pub fn close(&self) {
        let (lock, ready) = &*self.state;
        let mut state = lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());

        state.closed = true;
        state.value = None;
        ready.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        let (lock, _ready) = &*self.state;
        let state = lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());

        state.closed
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_latest_slot_replaces_the_unread_value() {
        let slot = LatestSlot::new();

        assert!(slot.set(1));
        assert!(slot.set(2));
        assert_eq!(slot.try_take(), Some(2));
        assert_eq!(slot.try_take(), None);
    }

    #[test]
    fn test_latest_slot_close_drops_the_waiting_value() {
        let slot = LatestSlot::new();
        slot.set(1);
        slot.close();

        assert!(slot.is_closed());
        assert!(!slot.set(2));
        assert_eq!(slot.try_take(), None);
        assert_eq!(slot.take(), None);
    }
}
