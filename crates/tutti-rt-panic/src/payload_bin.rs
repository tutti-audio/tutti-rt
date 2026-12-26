use std::mem;

use tutti_rt_lock::Mutex;

use crate::Payload;

/// A place to keep panic payloads until a thread that may free memory drops them.
///
/// The thread that caught the panic, such as the audio thread, calls [`put`](Self::put). A thread
/// that may free calls [`clear`](Self::clear) now and then. A `put` never waits, allocates or
/// frees.
///
/// # Examples
///
/// ```
/// use tutti_rt_panic::{PayloadBin, catch};
/// use tutti_rt_scope::RealtimeScope;
///
/// let bin = PayloadBin::new();
/// {
///     let _block = RealtimeScope::enter(); // the audio callback
///     if let Err(payload) = catch(|| panic!("a callback went wrong")) {
///         bin.put(payload);
///     }
/// }
/// // Later, on a thread that may free.
/// bin.clear();
/// ```
#[derive(Debug)]
pub struct PayloadBin {
    slots: [Mutex<Option<Payload>>; Self::CAPACITY],
}

impl PayloadBin {
    /// How many payloads a bin keeps at once: 4.
    pub const CAPACITY: usize = 4;

    /// Creates an empty bin. Create it on a thread that may wait and allocate.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| Mutex::new_initialized(None)),
        }
    }

    /// Keeps `payload` until the next [`clear`](Self::clear).
    ///
    /// A payload that finds no room is leaked, because this thread may not free it.
    ///
    /// # Examples
    ///
    /// A fifth payload has no place, and is leaked:
    ///
    /// ```
    /// use tutti_rt_panic::{PayloadBin, catch};
    ///
    /// let bin = PayloadBin::new();
    /// for _ in 0..PayloadBin::CAPACITY + 1 {
    ///     bin.put(catch(|| panic!("boom")).unwrap_err());
    /// }
    /// bin.clear(); // frees four
    /// ```
    pub fn put(&self, payload: Payload) {
        for slot in &self.slots {
            if let Some(mut slot) = slot.try_lock()
                && slot.is_none()
            {
                *slot = Some(payload);
                return;
            }
        }
        mem::forget(payload);
    }

    /// Frees every payload in the bin. Call it on a thread that may free. See [`PayloadBin`] for an
    /// example.
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`](tutti_rt_scope::RealtimeScope).
    pub fn clear(&self) {
        for slot in &self.slots {
            // Freed after the lock is released, so a `put` finds the slot free.
            let payload = slot.lock().take();
            drop(payload);
        }
    }
}

impl Default for PayloadBin {
    fn default() -> Self {
        Self::new()
    }
}
