//! [`Claim`] and its guard; the protocol is documented on the types.

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

use crate::backoff::Backoff;
use crate::sync::{AtomicU32, Ordering, UnsafeCell};

const FREE: u32 = 0;
const HELD: u32 = 1;
const DEAD: u32 = 2;
const GONE: u32 = 3;

/// A value that one holder at a time can use.
///
/// [`try_claim`](Self::try_claim) takes the claim if it is free and never waits;
/// it is the call for the audio thread. [`claim`](Self::claim) waits for the
/// claim and is for a control thread. [`take`](Self::take) ends the claim and
/// returns the value. If a holder panics, the claim is dead for good (as a
/// poisoned `std::sync::Mutex` is): every later `claim` returns `None`, but
/// `take` still returns the value so it can be cleaned up.
///
/// Releasing a claim signals nothing: a waiting `claim` polls. That is
/// deliberate, because waking a waiter would need a lock or an allocation on the
/// releasing thread, and waiting for a claim is rare and happens off the audio
/// thread.
///
/// # Implementation notes
///
/// The claim is one `u32` word in one of four states: free, held, dead or gone;
/// the last two are final.
///
/// - `try_claim` is one compare-exchange from free to held with `Acquire`
///   ordering; a refusal writes nothing.
/// - A guard's drop is one `Release` store of free, or of dead when a panic
///   began while the guard was held. Only the holder writes the word while it is
///   held, so the store is exact, and whatever the holder wrote is visible to
///   the next claimer.
/// - `take` waits as `claim` does, then compare-exchanges free or dead to gone
///   and moves the value out. That compare-exchange is the only way out of free
///   or dead, so once the word is gone no `try_claim` or `claim` can succeed and
///   the one winner of that exchange alone touches the value.
///
/// The protocol is checked with the loom model checker (see
/// `tests/claim_loom.rs` in the repository).
///
/// # Examples
///
/// ```
/// use tutti_rt_claim::Claim;
///
/// let claim = Claim::new(vec![1, 2, 3]);
/// {
///     let mut guard = claim.try_claim().expect("free");
///     guard.push(4);
///     assert!(claim.try_claim().is_none()); // held: refused, not waited for
/// }
/// assert_eq!(claim.take(), Some(vec![1, 2, 3, 4]));
/// assert!(claim.try_claim().is_none()); // taken: gone for good
/// ```
pub struct Claim<T = ()> {
    word: AtomicU32,
    /// `Some` until [`take`](Self::take) moves it out; reached only by the
    /// holder (`HELD`) or the winner of the `GONE` compare-exchange.
    value: UnsafeCell<Option<T>>,
}

// SAFETY: the value is reached only through the word's protocol: by the one
// holder, or by the one winner of the terminal compare-exchange. Another
// thread can therefore receive the value by move (`take`) or by `&mut`
// (a guard), both of which need `T: Send`; `T: Sync` is never used.
unsafe impl<T: Send> Sync for Claim<T> {}

impl<T: Default> Default for Claim<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> fmt::Debug for Claim<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Claim")
            .field("word", &self.word)
            .finish_non_exhaustive()
    }
}

/// A guard that holds a [`Claim`]; it dereferences to the value.
///
/// Dropping it releases the claim, or kills it when a panic began while it was
/// held: the thread is panicking now and was not when the guard was taken (the
/// rule `std::sync::Mutex` uses to decide it is poisoned). A guard taken and
/// dropped during an unrelated unwind releases the claim.
///
/// A guard over a value that is not `Sync` is not `Sync`:
///
/// ```compile_fail
/// use std::cell::Cell;
/// use tutti_rt_claim::Claim;
///
/// fn sync<T: Sync>(_: &T) {}
/// let claim = Claim::new(Cell::new(0));
/// let guard = claim.try_claim().unwrap();
/// sync(&guard);
/// ```
#[must_use = "the claim is held only while the guard is held"]
pub struct ClaimGuard<'a, T = ()> {
    claim: &'a Claim<T>,
    /// Whether the thread was panicking when the guard was taken.
    panicking_at_take: bool,
    _held: PhantomData<&'a mut T>,
}

impl<T> Claim<T> {
    /// Creates a free claim on `value`.
    #[must_use]
    pub fn new(value: T) -> Self {
        Self {
            word: AtomicU32::new(FREE),
            value: UnsafeCell::new(Some(value)),
        }
    }

    /// Takes the claim if it is free, else returns `None` (held, dead or gone).
    /// Does not allocate, lock or wait: it is one compare-exchange.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_claim::Claim;
    ///
    /// let claim = Claim::new(0);
    /// let guard = claim.try_claim().expect("free");
    /// assert!(claim.try_claim().is_none());
    /// drop(guard);
    /// assert!(claim.try_claim().is_some());
    /// ```
    pub fn try_claim(&self) -> Option<ClaimGuard<'_, T>> {
        self.word
            .compare_exchange(FREE, HELD, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| ClaimGuard {
                claim: self,
                panicking_at_take: std::thread::panicking(),
                _held: PhantomData,
            })
    }

    /// Takes the claim, waiting while another holder has it.
    ///
    /// It spins briefly, then yields, then sleeps for up to a millisecond
    /// between tries. Do not call it on the audio thread. Returns `None` once
    /// the claim is dead or gone, including when it ends during the wait. It
    /// never returns when called from the thread that holds the claim: that
    /// thread is the one waiting.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_claim::Claim;
    ///
    /// let claim = Claim::new(5);
    /// *claim.claim().expect("not dead or gone") += 1;
    /// assert_eq!(claim.take(), Some(6));
    /// assert!(claim.claim().is_none()); // gone
    /// ```
    pub fn claim(&self) -> Option<ClaimGuard<'_, T>> {
        let mut backoff = Backoff::new();
        loop {
            if let Some(guard) = self.try_claim() {
                return Some(guard);
            }
            if matches!(self.word.load(Ordering::Acquire), DEAD | GONE) {
                return None;
            }
            backoff.snooze();
        }
    }

    /// Ends the claim and moves the value out, after any holder releases it
    /// (it waits as [`claim`](Self::claim) does, so do not call it on the audio
    /// thread). A claim killed by a panic still has its value. Returns `None`
    /// when the value was already taken. No claim can be taken after this
    /// returns. It never returns when called from the thread that holds the
    /// claim.
    pub fn take(&self) -> Option<T> {
        let mut backoff = Backoff::new();
        loop {
            let won = [FREE, DEAD].into_iter().any(|from| {
                self.word
                    .compare_exchange(from, GONE, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            });
            if won {
                // SAFETY: the compare-exchange left `FREE` or `DEAD` for `GONE`,
                // the only way out of either, so no guard exists or can be made
                // and this is the one access to the value.
                return self.value.with_mut(|p| unsafe { (*p).take() });
            }
            if self.word.load(Ordering::Acquire) == GONE {
                return None;
            }
            backoff.snooze();
        }
    }

    /// Returns `true` if a holder panicked while holding the claim.
    ///
    /// A dead claim never becomes free again: `claim` and `try_claim` return
    /// `None`, and `take` still returns the value. Once `take` has run the claim
    /// is gone, not dead.
    #[must_use]
    pub fn is_dead(&self) -> bool {
        self.word.load(Ordering::Acquire) == DEAD
    }
}

impl<T> Deref for ClaimGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the guard holds the claim (`HELD`), so this is the one
        // access to the value, and `take` has not run: it needs `FREE` or `DEAD`.
        self.claim
            .value
            .with(|p| unsafe { (*p).as_ref().expect("a held claim has its value") })
    }
}

impl<T> DerefMut for ClaimGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref`, and `&mut self` makes the borrow exclusive.
        self.claim
            .value
            .with_mut(|p| unsafe { (*p).as_mut().expect("a held claim has its value") })
    }
}

impl<T> Drop for ClaimGuard<'_, T> {
    fn drop(&mut self) {
        let next = if std::thread::panicking() && !self.panicking_at_take {
            DEAD
        } else {
            FREE
        };
        self.claim.word.store(next, Ordering::Release);
    }
}

impl<'a, T> core::fmt::Debug for ClaimGuard<'a, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ClaimGuard").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **One holder at a time**: a second `try_claim` is refused until the guard drops.
    #[test]
    fn a_held_claim_refuses_try_claim() {
        let claim = Claim::new(());
        let guard = claim.try_claim().expect("free");
        assert!(claim.try_claim().is_none());
        drop(guard);
        assert!(claim.try_claim().is_some());
    }

    /// **A waiter gets the claim once the holder releases it.**
    #[test]
    fn a_waiting_claim_is_granted_after_the_release() {
        let claim = Claim::new(());
        let guard = claim.try_claim().expect("free");
        std::thread::scope(|s| {
            let waiter = s.spawn(|| claim.claim().is_some());
            drop(guard);
            assert!(waiter.join().expect("waiter"));
        });
    }

    /// **A waiter parked in `claim` gets `None` when the holder panics.**
    #[test]
    fn a_waiter_gets_none_when_the_holder_panics() {
        let claim = Claim::new(());
        let guard = claim.try_claim().expect("free");
        std::thread::scope(|s| {
            let waiter = s.spawn(|| claim.claim().is_none());
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _guard = guard;
                panic!("the holder panics");
            }));
            assert!(caught.is_err());
            assert!(waiter.join().expect("waiter"));
        });
    }

    /// **A guard dropped by a panic that began while held kills the claim.**
    #[test]
    fn a_guard_dropped_while_panicking_kills_the_claim() {
        let claim = Claim::new(());
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = claim.try_claim().expect("free");
            panic!("the holder panics");
        }));
        assert!(caught.is_err());
        assert!(claim.is_dead());
        assert!(claim.try_claim().is_none());
        assert!(claim.claim().is_none());
    }

    /// **A guard taken and dropped during an unrelated unwind leaves the claim usable.**
    #[test]
    fn a_guard_taken_during_an_unwind_does_not_kill_the_claim() {
        struct TakesDuringUnwind<'a>(&'a Claim);
        impl Drop for TakesDuringUnwind<'_> {
            fn drop(&mut self) {
                drop(self.0.try_claim().expect("free"));
            }
        }
        let claim = Claim::new(());
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _taker = TakesDuringUnwind(&claim);
            panic!("an unrelated panic");
        }));
        assert!(caught.is_err());
        assert!(!claim.is_dead());
        assert!(claim.try_claim().is_some());
    }

    /// **A guard reads and writes the claimed value**, and a later holder sees the write.
    #[test]
    fn a_guard_reads_and_writes_the_value() {
        let claim = Claim::new(5u32);
        {
            let mut guard = claim.try_claim().expect("free");
            assert_eq!(*guard, 5);
            *guard += 1;
        }
        assert_eq!(*claim.claim().expect("free"), 6);
    }

    /// **`take` waits out a holder**, then returns the holder's last write.
    #[test]
    fn take_waits_for_the_holder_and_gets_its_write() {
        let claim = Claim::new(0u32);
        let mut guard = claim.try_claim().expect("free");
        std::thread::scope(|s| {
            let taker = s.spawn(|| claim.take());
            *guard = 9;
            drop(guard);
            assert_eq!(taker.join().expect("taker"), Some(9));
        });
        assert!(!claim.is_dead(), "gone is not dead");
        assert!(claim.try_claim().is_none());
        assert!(claim.claim().is_none());
        assert_eq!(claim.take(), None);
    }

    /// **A claim killed by a panic still gives its value to `take`.**
    #[test]
    fn take_after_a_holder_panicked_gets_the_value() {
        let claim = Claim::new(3u32);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = claim.try_claim().expect("free");
            panic!("the holder panics");
        }));
        assert!(caught.is_err());
        assert_eq!(claim.take(), Some(3));
        assert_eq!(claim.take(), None);
    }

    /// Counts its drops.
    struct Counted<'a>(&'a std::sync::atomic::AtomicU32);
    impl Drop for Counted<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// **The value drops once**: with an untaken claim, after a `take`, and
    /// with a claim killed by a panic.
    #[test]
    fn the_value_drops_exactly_once() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let drops = AtomicU32::new(0);
        drop(Claim::new(Counted(&drops)));
        assert_eq!(drops.load(Ordering::Relaxed), 1);

        let claim = Claim::new(Counted(&drops));
        drop(claim.take().expect("present"));
        assert_eq!(drops.load(Ordering::Relaxed), 2);
        drop(claim);
        assert_eq!(drops.load(Ordering::Relaxed), 2);

        let claim = Claim::new(Counted(&drops));
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = claim.try_claim().expect("free");
            panic!("the holder panics");
        }));
        assert!(caught.is_err());
        drop(claim);
        assert_eq!(drops.load(Ordering::Relaxed), 3);
    }
}
