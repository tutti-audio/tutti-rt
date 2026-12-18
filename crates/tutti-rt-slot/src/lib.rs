//! Move one owned value between a control thread and the audio thread, without a
//! lock.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **control
//! thread** is any other thread, where all of that is fine. A **block** is one
//! call of the audio callback.
//!
//! [`slot`] creates a pair. The [`SlotSender`] stays on a control thread: it
//! [sends](SlotSender::send) the value (or a replacement for the one the audio
//! thread has), [recalls](SlotSender::recall) it and
//! [takes back](SlotSender::take_back) what comes back. The [`SlotReceiver`]
//! goes to the audio thread, which calls [`receive`](SlotReceiver::receive) once
//! per block and uses the value through `&mut`. The value is in exactly one
//! place at a time, and neither thread waits for the other: until the audio
//! thread's next `receive`, it renders with what it has, and the control thread
//! looks again later.
//!
//! What comes back is a [`Returned`], which says why: a recall, a replacement,
//! or the receiver being dropped. A recall can carry a reason ([`slot_with_reason`]),
//! which the audio thread reads with [`recall_reason`](SlotReceiver::recall_reason).
//!
//! # Examples
//!
//! Send a value, let the audio thread use it, recall it to stop it, and take it
//! back (a plugin driver that stops its processor before reconfiguring it):
//!
//! ```
//! use std::sync::atomic::{AtomicBool, Ordering};
//! use tutti_rt_slot::{Returned, slot};
//!
//! struct Processor {
//!     gain: f32,
//!     stopped: bool,
//! }
//!
//! let (mut sender, mut receiver) = slot::<Processor>();
//! let running = AtomicBool::new(false);
//!
//! std::thread::scope(|scope| {
//!     // The audio thread owns the receiver and calls `receive` once per block.
//!     scope.spawn(|| {
//!         while receiver.receive(|_| {}, |_, _| {}).is_none() {
//!             std::thread::yield_now();
//!         }
//!         running.store(true, Ordering::Release);
//!         // A recall makes `receive` run the closure on the processor and give it back.
//!         while receiver.receive(|processor| processor.stopped = true, |_, _| {}).is_some() {
//!             std::thread::yield_now();
//!         }
//!     });
//!
//!     // The control thread owns the sender.
//!     sender.send(Processor { gain: 0.5, stopped: false }).ok().expect("nothing is in flight");
//!     while !running.load(Ordering::Acquire) {
//!         std::thread::yield_now();
//!     }
//!     assert!(sender.recall(()).is_none(), "the audio thread has it");
//!     let returned = loop {
//!         if let Some(returned) = sender.take_back() {
//!             break returned;
//!         }
//!         std::thread::yield_now();
//!     };
//!     let Returned::Recalled(processor) = returned else { panic!("answers a recall") };
//!     assert!(processor.stopped);
//!     assert_eq!(processor.gain, 0.5);
//! });
//! ```
//!
//! Replace the value the audio thread has with a new one (a renderer that
//! switches instances; [`SlotSender::send`] states the order of the `is_pending`
//! check, the `take_back` drain and the send when the sender is not in step with
//! the audio thread). `keep` runs on the old and the new value, so the new one
//! can take over the old one's state before the audio thread switches to it:
//!
//! ```
//! use tutti_rt_slot::{Returned, slot};
//!
//! struct Renderer {
//!     phase: f32,
//! }
//!
//! let (mut sender, mut receiver) = slot::<Renderer>();
//! sender.send(Renderer { phase: 0.0 }).ok().expect("nothing is in flight");
//! // A block on the audio thread: the first renderer arrives.
//! receiver.receive(|_| {}, |_, _| {}).expect("a value was sent").phase = 0.25;
//!
//! sender.send(Renderer { phase: 0.0 }).ok().expect("the first one was received");
//! // The next block: the new renderer continues from the old one's phase.
//! let current = receiver
//!     .receive(|_| {}, |old, new| new.phase = old.phase)
//!     .expect("the receiver has a value");
//! assert_eq!(current.phase, 0.25);
//!
//! // The old renderer comes back to the control thread, which drops it there.
//! let Some(Returned::Replaced(old)) = sender.take_back() else { panic!("the old one comes back") };
//! assert_eq!(old.phase, 0.25);
//! ```
//!
//! # Implementation notes
//!
//! ## The protocol
//!
//! Two bounded queues from `crossbeam-queue`, and three flags. `to_receiver`
//! (capacity 1) carries a sent value. `to_sender` (capacity 2) carries a
//! [`Returned`]. The `pending` flag is raised by a send and lowered once the
//! value has left `to_receiver` and every return it causes is in `to_sender`; the
//! `recall` flag is raised by a recall and lowered by the receiver once it has
//! answered; the `receiver_dropped` flag is raised by the receiver's drop. The
//! reason of a recall is one `crossbeam_utils::atomic::AtomicCell<Option<W>>`, which
//! is why `W` is `Copy`; the constructor refuses at compile time a `W` for which
//! the cell would need a lock.
//!
//! The crate has no `unsafe` code. The receiver's value is a plain field of the
//! receiver.
//!
//! ## Why a push into `to_sender` never fails
//!
//! The receiver cannot wait for room, so room must be certain. [`send`] is
//! refused unless nothing is in flight: `pending` and `recall` are lowered, the
//! receiver is alive and `to_sender` is empty. The flags are lowered only after
//! the pushes they cover, with `Release`, and `send` reads them with `Acquire`
//! before it looks at `to_sender`, so a send that is admitted finds every earlier
//! return already in `to_sender`; the sender empties it with `take_back` before it
//! sends again. From then on the receiver pushes at most two returns before the
//! sender takes one back:
//!
//! - the old value as [`Returned::Replaced`] when it receives the send, and then
//!   the new value as [`Returned::Recalled`] if a recall follows;
//! - the old value as `Replaced` and then the new one as [`Returned::Dropped`]
//!   if the receiver is dropped;
//! - on a drop with a send still in `to_receiver`, the value it has and the
//!   value on its way, both as `Dropped`.
//!
//! No other send is admitted until both are taken back, so `to_sender` has room
//! for each push. The tests drive these cases one by one, and a two-thread stress
//! test makes them race.
//!
//! ## Withdrawing a send
//!
//! [`recall`](SlotSender::recall) pops `to_receiver` itself. A pop by any thread
//! is atomic, so exactly one of the receiver and the sender gets the value: if
//! the sender does, it lowers `pending` and returns the value at once; if the
//! receiver does, the recall reaches the receiver's value through the flag. A
//! recall always raises the flag, because a withdrawn send may have been a
//! replacement and the receiver may have an older value to give back. A flag the
//! receiver finds with no value to answer is lowered at that `receive`; no send
//! is admitted before then.
//!
//! ## No loom model
//!
//! The protocol rests on the guarantees of `ArrayQueue` (an atomic push and
//! pop, and a push that is visible to the pop that returns it) and on the
//! `Release`/`Acquire` pairs above. `ArrayQueue` has no loom support, so a model
//! cannot run the shipped code, and a model of a stand-in queue would check the
//! stand-in. The tests instead run the shipped code on two threads for many
//! rounds with random operations, and count every value created against every
//! value dropped or returned.
//!
//! ## The receiver going away
//!
//! Dropping the [`SlotReceiver`] never destroys the value on the dropping
//! thread through the slot: the value goes back as [`Returned::Dropped`], and a
//! send still on its way is withdrawn and goes back the same way. The drop
//! belongs on a control thread; a debug build panics if it runs inside an
//! `RealtimeScope`. A receiver that is leaked returns nothing: the sender must not
//! wait for it.
//!
//! [`send`]: SlotSender::send

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_queue::ArrayQueue;
use crossbeam_utils::atomic::AtomicCell;
use tutti_rt_scope::ControlDrop;

/// The state the two ends share.
struct Shared<T, W> {
    /// A sent value, capacity 1: the sender pushes it, and either end pops it.
    to_receiver: ArrayQueue<T>,
    /// What comes back, capacity 2 (see the crate's notes): the receiver pushes,
    /// the sender pops.
    to_sender: ArrayQueue<Returned<T>>,
    /// Raised by a send, lowered by whichever end pops the value once the pushes
    /// that follow are in `to_sender`.
    pending: AtomicBool,
    /// Raised by a recall, lowered by the receiver after it answered or found
    /// nothing to answer.
    recall: AtomicBool,
    /// The reason of the last recall, until the next send.
    reason: AtomicCell<Option<W>>,
    /// Raised by the receiver's drop, after its pushes.
    receiver_dropped: AtomicBool,
}

impl<T, W: Copy> Shared<T, W> {
    /// Evaluated when the constructor names it: a `W` whose cell would take a
    /// lock does not compile.
    const REASON_IS_LOCK_FREE: () = assert!(
        AtomicCell::<Option<W>>::is_lock_free(),
        "the recall reason `W` must be small enough for a lock-free atomic (at most 8 bytes, with its `Option`)"
    );

    fn new() -> Self {
        let () = Self::REASON_IS_LOCK_FREE;
        Self {
            to_receiver: ArrayQueue::new(1),
            to_sender: ArrayQueue::new(2),
            pending: AtomicBool::new(false),
            recall: AtomicBool::new(false),
            reason: AtomicCell::new(None),
            receiver_dropped: AtomicBool::new(false),
        }
    }

    /// Pushes a return. The caller is the receiver, and the crate's invariant
    /// leaves room.
    fn give_back(&self, returned: Returned<T>) {
        if self.to_sender.push(returned).is_err() {
            unreachable!(
                "a send is admitted only when `to_sender` is empty, and at most two returns follow"
            );
        }
    }
}

/// How a value came back to the sender ([`SlotSender::take_back`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Returned<T> {
    /// The receiver gave the value back in answer to a recall, after running the
    /// closure given to [`receive`](SlotReceiver::receive) on it.
    Recalled(T),
    /// A newer value arrived and the receiver switched to it; this is the old one.
    Replaced(T),
    /// The [`SlotReceiver`] was dropped, so this value, which it had or which was
    /// still on its way, comes back as it was.
    Dropped(T),
}

impl<T> Returned<T> {
    /// Returns the value, whichever way it came back.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::Returned;
    ///
    /// assert_eq!(Returned::Replaced(3).into_inner(), 3);
    /// ```
    pub fn into_inner(self) -> T {
        match self {
            Self::Recalled(value) | Self::Replaced(value) | Self::Dropped(value) => value,
        }
    }
}

/// The control thread's end of a [`slot`]: it sends the value, recalls it and
/// takes back what comes back.
///
/// One thread uses it at a time (its methods take `&mut self`, and it is not
/// `Clone`).
pub struct SlotSender<T, W = ()> {
    shared: Arc<Shared<T, W>>,
}

impl<T, W> std::fmt::Debug for SlotSender<T, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlotSender").finish_non_exhaustive()
    }
}

/// The audio thread's end of a [`slot`]: it has the value and trades it at
/// [`receive`](Self::receive), once per block.
///
/// Drop it on a control thread; a debug build panics if it is dropped inside an
/// `RealtimeScope`. A value it has then goes back to the sender as it is, as
/// [`Returned::Dropped`]: this end never destroys what it was sent. To have the
/// value destroyed, take it out first with [`take`](Self::take) and drop it on a
/// control thread.
pub struct SlotReceiver<T, W = ()> {
    _control: ControlDrop<Self>,
    shared: Arc<Shared<T, W>>,
    value: Option<T>,
}

impl<T, W> std::fmt::Debug for SlotReceiver<T, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlotReceiver")
            .field("has_value", &self.value.is_some())
            .finish_non_exhaustive()
    }
}

/// Creates a slot and returns its two ends: the [`SlotSender`] for a control
/// thread and the [`SlotReceiver`] for the audio thread.
///
/// It allocates, on the calling (control) thread; neither end allocates after
/// it. `T: Send` because the value moves between threads. Its recalls carry no
/// reason; [`slot_with_reason`] is the pair whose recalls give one.
///
/// # Examples
///
/// ```
/// use tutti_rt_slot::{Returned, slot};
///
/// let (mut sender, mut receiver) = slot::<String>();
/// sender.send("voice".to_owned()).unwrap();
/// // The next block on the audio thread:
/// assert_eq!(receiver.receive(|_| {}, |_, _| {}).map(|v| v.as_str()), Some("voice"));
/// assert!(sender.recall(()).is_none()); // the receiver has it
/// // The block after: the recall is answered, after the closure ran.
/// assert!(receiver.receive(|v| v.push('!'), |_, _| {}).is_none());
/// assert_eq!(sender.take_back(), Some(Returned::Recalled("voice!".to_owned())));
/// ```
#[must_use]
pub fn slot<T: Send>() -> (SlotSender<T>, SlotReceiver<T>) {
    ends()
}

/// Creates a slot whose recalls carry a reason `W` ([`SlotSender::recall`]
/// writes it, [`SlotReceiver::recall_reason`] reads it).
///
/// `W` is `Copy` and `Send`, and small enough for a lock-free atomic: at most 8
/// bytes together with the `Option` that says there is no reason. A fieldless
/// enum or a small integer fits; a type that does not fails to compile. It
/// allocates, on the calling (control) thread; neither end allocates after it.
///
/// # Examples
///
/// ```
/// use tutti_rt_slot::slot_with_reason;
///
/// #[derive(Clone, Copy, Debug, PartialEq)]
/// enum Why {
///     RateChanged,
/// }
///
/// let (mut sender, mut receiver) = slot_with_reason::<u32, Why>();
/// sender.send(1).unwrap();
/// receiver.receive(|_| {}, |_, _| {});
/// sender.recall(Why::RateChanged);
/// assert!(receiver.receive(|_| {}, |_, _| {}).is_none()); // given back
/// assert_eq!(receiver.recall_reason(), Some(Why::RateChanged));
/// ```
///
/// A reason too large for a lock-free atomic is refused when the slot is built:
///
/// ```compile_fail
/// let _ = tutti_rt_slot::slot_with_reason::<u32, [u64; 4]>();
/// ```
#[must_use]
pub fn slot_with_reason<T: Send, W: Copy + Send>() -> (SlotSender<T, W>, SlotReceiver<T, W>) {
    ends()
}

/// The two ends over one new shared state; `Send` is the caller's to ask.
fn ends<T, W: Copy>() -> (SlotSender<T, W>, SlotReceiver<T, W>) {
    let shared = Arc::new(Shared::new());
    (
        SlotSender {
            shared: Arc::clone(&shared),
        },
        SlotReceiver {
            _control: ControlDrop::new(),
            shared,
            value: None,
        },
    )
}

impl<T, W: Copy> SlotSender<T, W> {
    /// Sends `value`: the audio thread's next [`receive`](SlotReceiver::receive)
    /// takes it, or, if the receiver already has a value, switches to it and
    /// returns the old one as [`Returned::Replaced`].
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` while anything is in flight: an earlier send the
    /// receiver has not received, a returned value not yet
    /// [taken back](Self::take_back), a recall pending, or the receiver dropped
    /// ([`is_receiver_dropped`](Self::is_receiver_dropped)). A recall stays
    /// pending until the receiver's next `receive` answers it, even after it
    /// withdrew a send, so try again after the next `take_back` or after the
    /// audio thread's next block.
    ///
    /// # Sending a replacement
    ///
    /// To send while the receiver has a value, do these three steps in this order:
    ///
    /// 1. Wait until [`is_pending`](Self::is_pending) is false and
    ///    [`is_receiver_dropped`](Self::is_receiver_dropped) is false.
    /// 2. Drain [`take_back`](Self::take_back) until it returns `None`.
    /// 3. Call `send`.
    ///
    /// The order matters because the receiver's `receive` pushes the old value as
    /// [`Returned::Replaced`] and only then lowers `pending` (`Release`), and
    /// `is_pending` loads it with `Acquire`. A sender that sees `pending` low also
    /// sees that return, so the drain in step 2 takes it. A sender that drains
    /// first and checks `is_pending` after can lose a race: the receiver receives
    /// between the two, the return is in the queue while `pending` is already low,
    /// and `send` is refused because a return is not yet taken back.
    ///
    /// Once `pending` is seen low and the returns are drained, the receiver pushes
    /// nothing more until the next send, provided no recall is raised. A recall
    /// raised after `pending` fell is answered at the receiver's next `receive`,
    /// which pushes a [`Returned::Recalled`]; until then `send` is refused. Drain
    /// again and retry after it. A refused `send` returns the value and changes
    /// nothing.
    ///
    /// # Examples
    ///
    /// The receiver receives a replacement between the sender's drain and its
    /// `is_pending` check. The wrong order is refused; the right order sends:
    ///
    /// ```
    /// use tutti_rt_slot::{Returned, slot};
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// sender.send(1).unwrap();
    /// receiver.receive(|_| {}, |_, _| {});
    /// sender.send(2).unwrap(); // a replacement the receiver has not received
    ///
    /// // Wrong order: drain, then check `is_pending`.
    /// assert_eq!(sender.take_back(), None);
    /// // The audio thread's next block, between the drain and the check:
    /// receiver.receive(|_| {}, |_, _| {});
    /// assert!(!sender.is_pending()); // the check passes ...
    /// assert_eq!(sender.send(3), Err(3)); // ... but `Replaced(1)` is not taken back
    ///
    /// // Right order: `is_pending` first, then the drain, then the send.
    /// assert!(!sender.is_pending() && !sender.is_receiver_dropped());
    /// assert_eq!(sender.take_back(), Some(Returned::Replaced(1)));
    /// assert_eq!(sender.take_back(), None);
    /// assert!(sender.send(3).is_ok());
    ///
    /// // The next replacement, with the receive during the wait for `is_pending`:
    /// while sender.is_pending() {
    ///     receiver.receive(|_| {}, |_, _| {}); // the audio thread, in its own time
    /// }
    /// assert_eq!(sender.take_back(), Some(Returned::Replaced(2)));
    /// assert_eq!(sender.take_back(), None);
    /// assert!(sender.send(4).is_ok());
    /// ```
    ///
    /// The refusals:
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// assert!(sender.send(1).is_ok());
    /// assert_eq!(sender.send(2), Err(2)); // the first is not received yet
    /// assert_eq!(receiver.receive(|_| {}, |_, _| {}), Some(&mut 1));
    /// assert!(sender.send(2).is_ok()); // now a replacement
    /// ```
    pub fn send(&mut self, value: T) -> Result<(), T> {
        let shared = &*self.shared;
        // The flags first, with `Acquire`, then the queue: a flag is lowered
        // after the pushes it covers, so a lowered flag shows them.
        if shared.receiver_dropped.load(Ordering::Acquire)
            || shared.recall.load(Ordering::Acquire)
            || shared.pending.load(Ordering::Acquire)
            || !shared.to_sender.is_empty()
        {
            return Err(value);
        }
        // Before the push, so the clear that follows the receiver's pop is later.
        shared.pending.store(true, Ordering::Release);
        if let Err(value) = shared.to_receiver.push(value) {
            shared.pending.store(false, Ordering::Release);
            return Err(value);
        }
        // After the push: a receiver that reads no reason finds the value.
        shared.reason.store(None);
        Ok(())
    }

    /// Asks for the value back. A send the receiver has not received is
    /// withdrawn and returned here at once; a value the receiver has comes back
    /// through [`take_back`](Self::take_back) after its next
    /// [`receive`](SlotReceiver::receive), and this call returns `None`.
    ///
    /// `why` is what [`SlotReceiver::recall_reason`] returns from now until the
    /// next send, whether the value is withdrawn here or asked back from the
    /// receiver. It is stored before the recall is raised, so a receiver that
    /// answers the recall reads it.
    ///
    /// The recall is raised even when it withdraws a send: that send may have
    /// been a replacement, and the receiver then has an older value to give back.
    /// Until the receiver's next `receive` answers it, [`send`](Self::send) is
    /// refused.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// sender.send(1).unwrap();
    /// assert_eq!(sender.recall(()), Some(1)); // not received yet: back at once
    /// assert!(receiver.receive(|_| {}, |_, _| {}).is_none());
    /// ```
    pub fn recall(&mut self, why: W) -> Option<T> {
        let shared = &*self.shared;
        shared.reason.store(Some(why));
        // A pop by either end is atomic: exactly one of the two gets the value.
        let withdrawn = shared.to_receiver.pop();
        if withdrawn.is_some() {
            shared.pending.store(false, Ordering::Release);
        }
        shared.recall.store(true, Ordering::Release);
        withdrawn
    }

    /// Takes back what the receiver returned, oldest first, or `None` if nothing
    /// has come back.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::{Returned, slot};
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// assert_eq!(sender.take_back(), None);
    /// sender.send(1).unwrap();
    /// receiver.receive(|_| {}, |_, _| {});
    /// drop(receiver);
    /// assert_eq!(sender.take_back(), Some(Returned::Dropped(1)));
    /// ```
    pub fn take_back(&mut self) -> Option<Returned<T>> {
        self.shared.to_sender.pop()
    }

    /// Returns whether a sent value is not yet received: it has been sent and
    /// neither the receiver's `receive` nor a [`recall`](Self::recall) has taken
    /// it.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.shared.pending.load(Ordering::Acquire)
    }

    /// Returns whether the [`SlotReceiver`] was dropped. Once it is, every
    /// [`send`](Self::send) is refused.
    #[must_use]
    pub fn is_receiver_dropped(&self) -> bool {
        self.shared.receiver_dropped.load(Ordering::Acquire)
    }
}

impl<T, W: Copy> SlotReceiver<T, W> {
    /// Receives, once per block, and returns the value now here.
    ///
    /// - If a value was sent and none is here, it takes the sent one.
    /// - If a value was sent and one is here, it runs `keep(&mut old, &mut new)`,
    ///   switches to the new value and returns the old one to the sender as
    ///   [`Returned::Replaced`].
    /// - If a recall is pending and a value is here, it runs `on_recall(&mut value)`
    ///   and returns the value as [`Returned::Recalled`]; the result is then `None`.
    ///   A recall with no value here is cleared.
    ///
    /// It allocates nothing, frees nothing and never waits: it pops one queue
    /// and pushes at most two returns, each into room the sender's checks leave
    /// (see the crate's implementation notes). A closure that is not needed is
    /// not run.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (mut sender, mut receiver) = slot::<Vec<u32>>();
    /// sender.send(vec![1]).unwrap();
    /// let value = receiver.receive(|_| {}, |_, _| {}).unwrap();
    /// value.push(2);
    /// sender.send(vec![9]).unwrap();
    /// // Carry the old contents over to the new value.
    /// let value = receiver
    ///     .receive(|_| {}, |old, new| new.extend_from_slice(old))
    ///     .unwrap();
    /// assert_eq!(value, &[9, 1, 2]);
    /// ```
    pub fn receive(
        &mut self,
        on_recall: impl FnOnce(&mut T),
        keep: impl FnOnce(&mut T, &mut T),
    ) -> Option<&mut T> {
        let shared = &*self.shared;
        if let Some(mut new) = shared.to_receiver.pop() {
            match self.value.take() {
                None => self.value = Some(new),
                Some(mut old) => {
                    keep(&mut old, &mut new);
                    self.value = Some(new);
                    shared.give_back(Returned::Replaced(old));
                }
            }
            // After the return is in `to_sender`: the sender sends again only
            // after it sees this.
            shared.pending.store(false, Ordering::Release);
        }
        if shared.recall.load(Ordering::Acquire) {
            if let Some(mut value) = self.value.take() {
                on_recall(&mut value);
                shared.give_back(Returned::Recalled(value));
            }
            // After the return: `send` reads this flag before `to_sender`.
            shared.recall.store(false, Ordering::Release);
        }
        self.value.as_mut()
    }

    /// Returns a mutable reference to the value here, if any, without
    /// receiving.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// assert_eq!(receiver.get_mut(), None);
    /// sender.send(5).unwrap();
    /// assert_eq!(receiver.get_mut(), None, "not received yet");
    /// receiver.receive(|_| {}, |_, _| {});
    /// assert_eq!(receiver.get_mut(), Some(&mut 5));
    /// ```
    pub fn get_mut(&mut self) -> Option<&mut T> {
        self.value.as_mut()
    }

    /// Takes the value out of the slot and returns it to you, so it is destroyed
    /// when you drop it. Drop it on a control thread: dropping may free memory.
    ///
    /// A recall pending for it is cleared at the next [`receive`](Self::receive).
    pub fn take(&mut self) -> Option<T> {
        self.value.take()
    }

    /// Returns why this end has no value: the reason of the last
    /// [`SlotSender::recall`], until a send follows it. `None` while this end
    /// has a value, before any recall, and after the send that answers it.
    ///
    /// It is one lock-free load. A send publishes its value before it clears the
    /// reason, so a `None` read after a recall means the sent value is on its way:
    /// the next [`receive`](Self::receive) finds it, unless it is recalled again.
    #[must_use]
    pub fn recall_reason(&self) -> Option<W> {
        if self.value.is_some() {
            return None;
        }
        self.shared.reason.load()
    }
}

impl<T, W> Drop for SlotReceiver<T, W> {
    fn drop(&mut self) {
        let shared = &*self.shared;
        // The two pushes are the most the sender's checks leave room for.
        if let Some(value) = self.value.take() {
            push_dropped(shared, value);
        }
        if let Some(value) = shared.to_receiver.pop() {
            push_dropped(shared, value);
            shared.pending.store(false, Ordering::Release);
        }
        // After the pushes: a sender that sees it takes them back.
        shared.receiver_dropped.store(true, Ordering::Release);
    }
}

/// Pushes a value as dropped; not on the audio thread (the drop is control-side).
fn push_dropped<T, W>(shared: &Shared<T, W>, value: T) {
    if shared.to_sender.push(Returned::Dropped(value)).is_err() {
        unreachable!(
            "a send is admitted only when `to_sender` is empty, and at most two returns follow"
        );
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
