use std::time::Duration;

use std::sync::Arc;

use crate::sync::{AtomicBool, Ordering, current, fence, park};

/// The waking half of a parker pair: it wakes the one [`Parker`] made with it.
///
/// Clones wake the same parker; any number of threads unpark. Call
/// [`unpark`](Self::unpark) after you write the data that the parker's
/// `pending` closure reads.
#[derive(Clone)]
pub struct Unparker {
    inner: Arc<Inner>,
}

/// The waiting side of a parker pair, made by [`parker()`].
///
/// One parker exists per pair: it is not `Clone` and parks through
/// `&mut self`. It is `Send`, so a control thread makes the pair and moves
/// the parker to the thread that parks. It binds the thread of its first
/// park; a park from any other thread panics (an unpark wakes the bound
/// thread, so a park elsewhere would never be woken).
///
/// ```
/// use std::sync::Arc;
/// use std::sync::atomic::{AtomicBool, Ordering};
/// use tutti_rt_parker::parker;
///
/// let (unparker, mut parker) = parker();
/// let work = Arc::new(AtomicBool::new(false));
/// let thread = {
///     let work = Arc::clone(&work);
///     std::thread::spawn(move || {
///         while !work.load(Ordering::Acquire) {
///             parker.park(|| work.load(Ordering::Acquire));
///         }
///     })
/// };
/// work.store(true, Ordering::Release); // publish, then unpark
/// unparker.unpark();
/// thread.join().unwrap();
/// ```
pub struct Parker {
    inner: Arc<Inner>,
    /// The thread of the first park.
    bound: Option<crate::sync::ThreadId>,
}

/// The state both sides share. Aligned to two cache lines, so the `parked`
/// flags of a slice of unparkers do not share lines.
#[repr(align(128))]
struct Inner {
    parked: AtomicBool,
    thread: std::sync::OnceLock<crate::sync::Thread>,
}

/// Creates a parker pair: its waking [`Unparker`] and its one [`Parker`].
///
/// # Examples
///
/// ```
/// let (unparker, parker) = tutti_rt_parker::parker();
/// assert!(!unparker.is_parked());
/// # drop(parker);
/// ```
#[must_use]
pub fn parker() -> (Unparker, Parker) {
    let inner = Arc::new(Inner {
        parked: AtomicBool::new(false),
        thread: std::sync::OnceLock::new(),
    });
    (
        Unparker {
            inner: Arc::clone(&inner),
        },
        Parker { inner, bound: None },
    )
}

impl Unparker {
    /// Wakes the parker if it is parked, or about to park.
    ///
    /// Returns `true` if it found the parker parked or about to park, `false` if
    /// it was awake. Call it after you write the data that the parker's
    /// `pending` closure reads. It does not allocate, lock or wait.
    ///
    /// # Examples
    ///
    /// ```
    /// let (unparker, _parker) = tutti_rt_parker::parker();
    /// assert!(!unparker.unpark()); // nobody is parked
    /// ```
    pub fn unpark(&self) -> bool {
        fence(Ordering::SeqCst);
        self.unpark_after_fence()
    }

    /// Wakes the first `n` parkers in `unparkers` that are parked, with one
    /// fence for the whole call. Returns how many were woken.
    ///
    /// It goes through `unparkers` in order and skips parkers that are awake, so
    /// fewer than `n` wake when fewer are parked. Calling [`unpark`](Self::unpark) `n`
    /// times issues one fence each; with `n == 0` this issues none. The same
    /// rules as `unpark` apply: call it after the write the parkers' closures
    /// read.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_parker::{Unparker, parker};
    ///
    /// let (a, _pa) = parker();
    /// let (b, _pb) = parker();
    /// assert_eq!(Unparker::unpark_first(&[a, b], 2), 0); // none is parked
    /// ```
    pub fn unpark_first(unparkers: &[Unparker], n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        fence(Ordering::SeqCst);
        let mut woken = 0;
        for unparker in unparkers {
            if woken == n {
                break;
            }
            if unparker.unpark_after_fence() {
                woken += 1;
            }
        }
        woken
    }

    /// Like [`unpark`](Self::unpark), without the leading fence.
    ///
    /// Call `std::sync::atomic::fence(Ordering::SeqCst)` after your write and
    /// before this, once for several calls. Without that fence a wake-up can be
    /// lost: the fence is the waker's half of the store-load pair with the
    /// parker's fence in `park`, and the two are totally ordered, so either this
    /// sees the parker announced, or its closure sees your write.
    pub fn unpark_after_fence(&self) -> bool {
        let inner = &*self.inner;
        // The load first: the common case, a parker that is awake, is not a
        // read-modify-write on a line the parker owns.
        if inner.parked.load(Ordering::Relaxed) && inner.parked.swap(false, Ordering::Acquire) {
            if let Some(t) = inner.thread.get() {
                tutti_rt_scope::sanctioned(|| t.unpark());
            }
            return true;
        }
        false
    }

    /// Returns `true` if the parker has announced it is about to park, or is
    /// parked. It is for diagnostics and tests; it can be stale the moment it
    /// returns.
    pub fn is_parked(&self) -> bool {
        self.inner.parked.load(Ordering::Acquire)
    }
}

impl Parker {
    /// Blocks the calling thread until it is woken, unless `pending` returns
    /// `true`.
    ///
    /// `pending` should check the state the waking thread writes before it calls
    /// [`unpark`](Unparker::unpark). It may return without anything pending
    /// (spuriously), so call it in a loop.
    ///
    /// # Panics
    ///
    /// If the calling thread is not the one of this parker's first park.
    pub fn park(&mut self, pending: impl FnOnce() -> bool) {
        self.park_until(pending, None);
    }

    /// As [`park`](Self::park), returning after `timeout` at the latest.
    ///
    /// Under `--cfg loom` the timeout is ignored (loom has no timed park),
    /// which is the stricter model: no wake-up may be lost.
    ///
    /// # Panics
    ///
    /// If the calling thread is not the one of this parker's first park.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// let (_unparker, mut parker) = tutti_rt_parker::parker();
    /// // Nothing wakes it, so it returns when the timeout ends.
    /// parker.park_timeout(|| false, Duration::from_millis(1));
    /// ```
    pub fn park_timeout(&mut self, pending: impl FnOnce() -> bool, timeout: Duration) {
        self.park_until(pending, Some(timeout));
    }

    fn park_until(&mut self, pending: impl FnOnce() -> bool, timeout: Option<Duration>) {
        self.bind();
        self.arm(true, Ordering::Release);
        // Disarms on return and on a panic out of `pending`, so `parked` never
        // outlives the park.
        let _disarm = Disarm(&self.inner.parked);
        // Pairs with the fence in `unpark`: a write published before it is
        // seen by `pending`; one published after finds `parked` set and
        // unparks (an unpark before the park makes it return).
        fence(Ordering::SeqCst);
        if !pending() {
            match timeout {
                #[cfg(not(loom))]
                Some(t) => std::thread::park_timeout(t),
                _ => park(),
            }
        }
    }

    /// Binds the first parking thread, and refuses any other. Runs before
    /// `parked` is set, so an unparker that sees the flag sees the thread
    /// (the `Release` store, the unparker's `Acquire` swap).
    fn bind(&mut self) {
        let me = current();
        match self.bound {
            None => {
                self.bound = Some(me.id());
                // Only this parker sets it, once: the cell is empty.
                let _ = self.inner.thread.set(me);
            }
            Some(bound) => assert!(
                bound == me.id(),
                "a Parker parks on the thread of its first park: an unpark wakes that thread only"
            ),
        }
    }

    /// Every write to `parked` is a swap, so they are totally ordered with
    /// `unpark`'s: a plain store racing a swap is a case `loom` orders inside
    /// the swap's read-modify-write (its model then loses a wake-up no
    /// execution of the swap has). Only the parker's cold path pays for it.
    fn arm(&self, parked: bool, order: Ordering) {
        self.inner.parked.swap(parked, order);
    }
}

/// Clears `parked` when dropped: the parker's disarm, which a panic in the
/// `pending` closure also reaches. A swap, as in [`Parker::arm`].
struct Disarm<'a>(&'a AtomicBool);

impl Drop for Disarm<'_> {
    fn drop(&mut self) {
        self.0.swap(false, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for Unparker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Unparker")
            .field("parked", &self.is_parked())
            .finish()
    }
}

impl std::fmt::Debug for Parker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parker")
            .field("bound", &self.bound.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    /// The parker's thread: parks on `work` until it is set.
    fn spawn_parker(mut parker: Parker, work: &Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
        let work = Arc::clone(work);
        std::thread::spawn(move || {
            while !work.load(Ordering::Acquire) {
                parker.park(|| work.load(Ordering::Acquire));
            }
        })
    }

    /// A parked parker is woken by an unpark (`unpark` reports it), however
    /// late.
    #[test]
    fn an_unpark_wakes_a_parked_parker() {
        let (unparker, parker) = parker();
        let work = Arc::new(AtomicBool::new(false));
        let t = spawn_parker(parker, &work);
        // Wait until it is parked (`parked` is set just before the park).
        while !unparker.is_parked() {
            std::thread::yield_now();
        }
        assert!(!t.is_finished());
        // Unpark with `work` still false: the parker's check is false, so it
        // is committed to park, and this unpark must find `parked`. (Storing
        // `work` first races: a parker that sees it before parking clears
        // `parked` and leaves, and `unpark` truthfully returns false.)
        assert!(unparker.unpark());
        // Now the work, and an unpark that must not be lost; its return is
        // not asserted, since the parker may already be awake.
        work.store(true, Ordering::Release);
        unparker.unpark();
        t.join().unwrap();
    }

    /// Nothing parked: an unpark reports `false` and costs no thread wake.
    #[test]
    fn an_unpark_with_no_parked_thread_reports_it() {
        let (unparker, _parker) = parker();
        assert!(!unparker.unpark());
    }

    /// `unpark_first` reports the parkers it woke: none for `n == 0`, and
    /// two for `n == 2` of three parked parkers (which holds unless two of
    /// them are mid-spurious-return at once). That it wakes at most `n`, in
    /// order, is the loom model's property.
    #[test]
    fn unpark_first_reports_the_parkers_it_woke() {
        let done = Arc::new(AtomicBool::new(false));
        let (unparkers, threads): (Vec<_>, Vec<_>) = (0..3)
            .map(|_| {
                let (unparker, mut parker) = parker();
                let done = Arc::clone(&done);
                let t = std::thread::spawn(move || {
                    while !done.load(Ordering::Acquire) {
                        parker.park(|| done.load(Ordering::Acquire));
                    }
                });
                (unparker, t)
            })
            .unzip();
        for unparker in &unparkers {
            while !unparker.is_parked() {
                std::thread::yield_now();
            }
        }
        assert_eq!(Unparker::unpark_first(&unparkers, 0), 0);
        assert_eq!(Unparker::unpark_first(&unparkers, 2), 2);
        done.store(true, Ordering::Release);
        Unparker::unpark_first(&unparkers, 3);
        for t in threads {
            t.join().unwrap();
        }
    }

    /// A timed park with nothing pending returns on its own: the test ends.
    #[test]
    fn a_timed_park_returns_without_an_unpark() {
        let (unparker, mut parker) = parker();
        parker.park_timeout(|| false, Duration::from_millis(20));
        assert!(
            !unparker.is_parked(),
            "the parker disarmed itself on return"
        );
    }

    /// A closure that is already true keeps the parker from parking.
    #[test]
    fn a_pending_park_does_not_park() {
        let (unparker, mut parker) = parker();
        parker.park(|| true);
        assert!(!unparker.is_parked());
    }

    /// A panic in `pending` disarms the parker: it is not parked, so an
    /// unpark reports `false`.
    #[test]
    fn a_panicking_pending_leaves_the_parker_disarmed() {
        let (unparker, mut parker) = parker();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            parker.park(|| panic!("pending panics"));
        }));
        assert!(panic.is_err());
        assert!(!unparker.is_parked());
        assert!(!unparker.unpark());
    }

    /// A park from a thread other than the first park's panics, naming the
    /// misuse: an unpark would wake the first thread only.
    #[test]
    fn a_park_from_a_second_thread_panics() {
        let (_unparker, mut parker) = parker();
        parker.park(|| true);
        let panic = std::thread::spawn(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                parker.park(|| true);
            }))
            .expect_err("a second thread's park panics")
        })
        .join()
        .unwrap();
        let message = panic.downcast_ref::<&str>().copied().unwrap_or_default();
        assert!(message.contains("thread of its first park"), "{message}");
    }
}
