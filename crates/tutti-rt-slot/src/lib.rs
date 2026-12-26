//! Lend an object to the audio thread, swap it for another, and get it back, without a lock.
//!
//! The *audio thread* is the thread a sound driver calls to fill each buffer. If it waits for
//! another thread, or frees memory, it can be late and you hear a click. So you cannot just put a
//! synthesizer or an effect behind a mutex and reconfigure it from your UI.
//!
//! A *slot* keeps one value that is in exactly one place at a time. [`slot`] gives you two ends:
//!
//! - The [`SlotSender`] stays on a *control thread* (any thread but the audio thread). It sends a
//!   value or a replacement, recalls it, and takes back what returns.
//! - The [`SlotReceiver`] goes to the audio thread, which calls [`receive`](SlotReceiver::receive)
//!   once per *block* (one call of its callback) and uses the value through `&mut`.
//!
//! The audio thread never waits for the control thread. Until its next `receive`, it renders with
//! what it has.
//!
//! # Examples
//!
//! Send a value, use it on the audio side, then ask for it back:
//!
//! ```
//! use tutti_rt_slot::{Returned, slot};
//!
//! let (mut sender, mut receiver) = slot::<Vec<f32>>();
//!
//! // On the control thread.
//! sender.send(vec![0.0; 4]).ok().expect("the slot is empty");
//!
//! // On the audio thread, once per block. The closures do nothing here.
//! let buffer = receiver.receive(|_| {}, |_, _| {}).expect("a value was sent");
//! buffer[0] = 1.0;
//!
//! // On the control thread: ask for it back.
//! assert!(sender.recall(()).is_none()); // not yet, the audio thread has it
//!
//! // The next block gives it up, and has no value any more.
//! assert!(receiver.receive(|_| {}, |_, _| {}).is_none());
//! let Some(Returned::Recalled(buffer)) = sender.take_back() else { panic!("it comes back") };
//! assert_eq!(buffer, [1.0, 0.0, 0.0, 0.0]);
//! ```
//!
//! The same with two real threads. The first closure runs on a processor that is being recalled:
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
//! Replace it, carrying state from the old one to the new:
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
//! # What you do, and where
//!
//! - To give the audio thread a value or a replacement: [`SlotSender::send`]. A replacement needs
//!   [three steps in order](SlotSender::send), listed on `send`.
//! - To ask for it back: [`SlotSender::recall`].
//! - To collect what returns: [`SlotSender::take_back`]. A [`Returned`] says why it came back.
//! - To tell the audio thread why it was recalled: [`slot_with_reason`].
//!
//! # Guarantees
//!
//! - The audio thread never waits, allocates or frees in [`receive`](SlotReceiver::receive).
//! - The control thread can wait in one call, [`take_back`](SlotSender::take_back), while the audio
//!   thread is part way through returning a value.
//! - A value is never destroyed by the slot. If the receiver is dropped, its value goes back to the
//!   sender.
//!
//! The crate needs `std` and has no `unsafe` code.

// How the slot works.
//
// The protocol.
//
// Two bounded queues from `crossbeam-queue`, one state word and one flag:
//
// - `to_receiver` (capacity 1) carries a sent value.
// - `to_sender` (capacity 2) carries a `Returned`.
// - The state word says where a sent value is: none is on its way, one is in `to_receiver` (stored
//   after its push), the receiver is taking it, or the receiver is closed.
// - The `recall` flag is raised by a recall and lowered by the receiver once it has answered.
//
// Only the end that moves the word out of "in `to_receiver`" pops it. So a pop never meets a push
// or another pop that is not finished.
//
// The reason of a recall is one `crossbeam_utils::atomic::AtomicCell<Option<W>>`, which is why `W`
// is `Copy`. The constructor refuses at compile time a `W` for which the cell would need a lock.
//
// What can wait.
//
// `ArrayQueue` makes no system call and takes no lock. But its pop spins while a push into the
// same slot is unfinished, and its push spins while a pop is.
//
// The state word keeps `receive`, `send`, `recall` and the receiver's drop
// from meeting either case. They never wait for the other thread, even one that is preempted part
// way through a call. `take_back` is the exception.
//
// Why a push into `to_sender` never fails.
//
// The receiver cannot wait for room, so room must be certain. `send` is refused unless nothing
// is in flight: no value is on its way, `recall` is lowered, the receiver is alive and `to_sender`
// is empty.
//
// The state word and the flag are cleared only after the pushes they cover, with `Release`, and
// `send` reads them with `Acquire` before it looks at `to_sender`. So a send that is admitted
// finds every earlier return already in `to_sender`, and the sender has emptied it with
// `take_back`.
//
// From then on the receiver pushes at most two returns before the sender takes one back:
//
// - the old value as `Returned::Replaced` when it receives the send, and then the new value as
//   `Returned::Recalled` if a recall follows;
// - the old value as `Replaced` and then the new one as `Returned::Dropped` if the receiver is
//   dropped;
// - on a drop with a send still in `to_receiver`, the value it has and the value on its way, both
//   as `Dropped`.
//
// No other send is admitted until both are taken back, so `to_sender` has room for each push.
//
// Withdrawing a send.
//
// `recall` moves the state word from "in `to_receiver`" to "none". Exactly
// one end can move it from there, so exactly one of the receiver and the sender gets the value.
// If the sender does, it pops and returns the value at once. If the receiver does, the recall
// reaches the receiver's value through the flag.
//
// A recall always raises the flag, because a withdrawn send may have been a replacement and the
// receiver may have an older value to give back. A flag the receiver finds with no value to answer
// is lowered at that `receive`; no send is admitted before then.
//
// The receiver going away.
//
// Dropping the `SlotReceiver` never destroys the value through the slot. The value goes back as
// `Returned::Dropped`, and a send still on its way is withdrawn and goes back the same way. A
// `send` that overlaps the drop either returns `Ok`, and the value comes back as `Dropped`, or
// returns the value in its `Err`.
//
// The drop belongs on a control thread; a debug build panics if it runs inside a `RealtimeScope`.
// A receiver that is leaked returns nothing, so the sender must not wait for it.

#![forbid(unsafe_code)]

// `tests/slot_loom.rs` runs the shipped code under loom, over every interleaving of the state
// word and the flag for a send, a recall and a receive against each other and against the
// receiver's drop. `ArrayQueue` has no loom support, so a model takes each of its calls as one
// step; the stress tests run the code on two threads with random operations and count every value
// created against every value dropped or returned.

mod sync;

use std::sync::Arc;

use crate::sync::{AtomicBool, AtomicU8, Ordering};
use crossbeam_queue::ArrayQueue;
use crossbeam_utils::atomic::AtomicCell;
use tutti_rt_scope::ControlDrop;

/// No sent value is on its way, and the receiver is there.
const EMPTY: u8 = 0;
/// A sent value is in `to_receiver`, its push finished.
const SENT: u8 = 1;
/// The receiver is taking the sent value: it pops it and pushes what it gives back.
const TAKING: u8 = 2;
/// The receiver is dropped, and everything it gives back is in `to_sender`.
const CLOSED: u8 = 3;

/// The state the two ends share.
struct Shared<T, W> {
    /// A sent value, capacity 1: the sender pushes it, and pops it only after
    /// moving `state` off `SENT`, or before ever storing `SENT`.
    to_receiver: ArrayQueue<T>,
    /// What comes back, capacity 2 (see the crate's notes): the receiver pushes,
    /// the sender pops.
    to_sender: ArrayQueue<Returned<T>>,
    /// `EMPTY`, `SENT`, `TAKING` or `CLOSED`. An end pops `to_receiver` only
    /// after it moved this off `SENT` itself.
    state: AtomicU8,
    /// Raised by a recall, lowered by the receiver after it answered or found
    /// nothing to answer.
    recall: AtomicBool,
    /// The reason of the last recall, until the next send.
    reason: AtomicCell<Option<W>>,
}

impl<T, W> Shared<T, W> {
    /// Takes the sent value for the receiver, if there is one and the sender has
    /// not withdrawn it. The state is `TAKING` until the caller stores the next.
    fn claim(&self) -> Option<T> {
        // `Acquire`: the push that `SENT` follows is visible to the pop.
        self.state
            .compare_exchange(SENT, TAKING, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        self.to_receiver.pop()
    }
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
            state: AtomicU8::new(EMPTY),
            recall: AtomicBool::new(false),
            reason: AtomicCell::new(None),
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

/// A value that came back to the sender, and why ([`SlotSender::take_back`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Returned<T> {
    /// The receiver gave it back to answer a recall, after running the `on_recall` closure of
    /// [`receive`](SlotReceiver::receive) on it.
    Recalled(T),
    /// A newer value arrived and the receiver switched to it. This is the old one.
    Replaced(T),
    /// The [`SlotReceiver`] was dropped, so the value it had, or one still on its way, comes back
    /// as it was.
    Dropped(T),
}

impl<T> Returned<T> {
    /// Returns the value, however it came back.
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

/// The control thread's end of a [`slot`]: it sends the value, recalls it and takes back what
/// returns.
///
/// One thread uses it at a time: its methods take `&mut self`, and it is not `Clone`.
pub struct SlotSender<T, W = ()> {
    shared: Arc<Shared<T, W>>,
}

impl<T, W> std::fmt::Debug for SlotSender<T, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlotSender").finish_non_exhaustive()
    }
}

/// The audio thread's end of a [`slot`]: it has the value, and trades it at
/// [`receive`](Self::receive) once per block.
///
/// Drop it on a control thread; a debug build panics if it is dropped inside a `RealtimeScope`. A
/// value it has then goes back to the sender as [`Returned::Dropped`], because this end never
/// destroys what it was sent. To destroy the value, take it out first with [`take`](Self::take) and
/// drop it on a control thread.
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

/// Creates a slot and returns its two ends.
///
/// It allocates, on the calling thread; neither end allocates after that. `T` is `Send` because the
/// value moves between threads. Recalls carry no reason; use [`slot_with_reason`] for that.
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

/// Creates a slot whose recalls carry a reason `W`, such as "the sample rate changed".
///
/// [`SlotSender::recall`] writes the reason and [`SlotReceiver::recall_reason`] reads it. It
/// allocates on the calling thread; neither end allocates after that.
///
/// `W` is `Copy` and `Send`, and small enough for a lock-free atomic: at most 8 bytes together with
/// the `Option` that says there is no reason. A fieldless enum or a small integer fits.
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
/// A reason too large for a lock-free atomic does not compile:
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
    /// Sends `value` to the audio thread.
    ///
    /// The next [`receive`](SlotReceiver::receive) takes it. If the receiver already has a value,
    /// it switches to the new one and returns the old one as [`Returned::Replaced`].
    ///
    /// # Sending a replacement
    ///
    /// To send while the receiver has a value, do these three steps in this order:
    ///
    /// 1. Wait until [`is_pending`](Self::is_pending) and
    ///    [`is_receiver_dropped`](Self::is_receiver_dropped) are both `false`.
    /// 2. Call [`take_back`](Self::take_back) until it returns `None`.
    /// 3. Call `send`.
    ///
    /// The order matters. `receive` pushes the old value as [`Returned::Replaced`] and only then
    /// marks the send received (`Release`), and `is_pending` loads that with `Acquire`. So once it
    /// is `false`, step 2 finds the return.
    ///
    /// If you drain first and check after, the receiver can receive between the two. The return is
    /// then waiting while `is_pending` is `false`, and `send` is refused.
    ///
    /// After steps 1 and 2 the receiver pushes nothing more until the next send, unless a recall is
    /// raised. A recall raised after `is_pending` became `false` is answered at the next `receive`
    /// with a [`Returned::Recalled`]; until then `send` is refused. Drain again and retry.
    ///
    /// # Errors
    ///
    /// Returns `Err(value)`, and changes nothing, while anything is in flight:
    ///
    /// - an earlier send has not been received;
    /// - a returned value has not been [taken back](Self::take_back);
    /// - a recall is pending, which lasts until the receiver's next `receive`, even after it
    ///   withdrew a send;
    /// - the receiver has been dropped.
    ///
    /// # Examples
    ///
    /// A send that is refused, then accepted:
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
    ///
    /// The receiver receives between the drain and the check. The wrong order is refused, and the
    /// right order sends:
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
    pub fn send(&mut self, value: T) -> Result<(), T> {
        let shared = &*self.shared;
        // The state and the flag first, with `Acquire`, then the queue: each is
        // cleared after the pushes it covers, so a cleared one shows them.
        if shared.state.load(Ordering::Acquire) != EMPTY
            || shared.recall.load(Ordering::Acquire)
            || !shared.to_sender.is_empty()
        {
            return Err(value);
        }
        shared.to_receiver.push(value)?;
        // After the push (`Release`): whoever finds `SENT` finds the value.
        if shared
            .state
            .compare_exchange(EMPTY, SENT, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            // The receiver closed after the check above. It never saw `SENT`, so
            // the value is still here and no one else pops it.
            if let Some(value) = shared.to_receiver.pop() {
                return Err(value);
            }
        }
        // After `SENT`: a receiver that reads no reason finds the value.
        shared.reason.store(None);
        Ok(())
    }

    /// Asks for the value back.
    ///
    /// A send the receiver has not received is withdrawn and returned here at once. A value the
    /// receiver has comes back through [`take_back`](Self::take_back) after its next
    /// [`receive`](SlotReceiver::receive), and this call returns `None`.
    ///
    /// `why` is what [`SlotReceiver::recall_reason`] returns from now until the next send. It is
    /// stored before the recall is raised, so a receiver that answers the recall reads it.
    ///
    /// The recall is raised even when it withdraws a send, because that send may have been a
    /// replacement and the receiver then has an older value to give back. Until the receiver's next
    /// `receive` answers it, [`send`](Self::send) is refused.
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
        // Either this or the receiver's claim moves the state off `SENT`, never
        // both. Only this end pushes, so the pop meets no unfinished push.
        // `Relaxed`: nothing is published with this store. The receiver only
        // fails its claim on it, and this thread makes the next push.
        let withdrawn = shared
            .state
            .compare_exchange(SENT, EMPTY, Ordering::Relaxed, Ordering::Relaxed)
            .ok()
            .and_then(|_| shared.to_receiver.pop());
        shared.recall.store(true, Ordering::Release);
        withdrawn
    }

    /// Returns the oldest value the receiver gave back, or `None`.
    ///
    /// If the receiver is in the middle of pushing that return, this call spins until the push
    /// finishes. So do not call it from a thread whose priority keeps the audio thread from
    /// running, such as a higher real-time priority on the same core.
    ///
    /// # Examples
    ///
    /// Nothing to take, then a value from a dropped receiver:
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
    ///
    /// [`SlotSender::recall`] only asks; the value arrives here. [`SlotReceiver::take`] is the
    /// other way out, on the receiver's side, and sends nothing back:
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// sender.send(1).unwrap();
    /// receiver.receive(|_| {}, |_, _| {});
    /// assert_eq!(receiver.take(), Some(1));
    /// assert_eq!(sender.take_back(), None);
    /// ```
    pub fn take_back(&mut self) -> Option<Returned<T>> {
        self.shared.to_sender.pop()
    }

    /// Returns `true` if a value was sent and neither [`receive`](SlotReceiver::receive) nor
    /// [`recall`](Self::recall) has taken it yet.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// sender.send(1).unwrap();
    /// assert!(sender.is_pending());
    /// receiver.receive(|_| {}, |_, _| {});
    /// assert!(!sender.is_pending());
    /// ```
    #[must_use]
    pub fn is_pending(&self) -> bool {
        matches!(self.shared.state.load(Ordering::Acquire), SENT | TAKING)
    }

    /// Returns `true` if the [`SlotReceiver`] was dropped. Every [`send`](Self::send) is then
    /// refused.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (sender, receiver) = slot::<u32>();
    /// drop(receiver);
    /// assert!(sender.is_receiver_dropped());
    /// ```
    #[must_use]
    pub fn is_receiver_dropped(&self) -> bool {
        self.shared.state.load(Ordering::Acquire) == CLOSED
    }
}

/// The second half of a replacement, done as it is dropped, so a `keep` that unwinds does it too:
/// the old value goes back, and the slot takes the next send.
struct Replacing<'a, T, W: Copy> {
    shared: &'a Shared<T, W>,
    old: Option<T>,
}

impl<T, W: Copy> Drop for Replacing<'_, T, W> {
    fn drop(&mut self) {
        if let Some(old) = self.old.take() {
            self.shared.give_back(Returned::Replaced(old));
        }
        // After the pop and the return: the sender pushes again only after it
        // sees this.
        self.shared.state.store(EMPTY, Ordering::Release);
    }
}

/// The second half of a recall, done as it is dropped, so an `on_recall` that unwinds does it
/// too: the value goes back, and the recall is cleared.
struct Recalling<'a, T, W: Copy> {
    shared: &'a Shared<T, W>,
    value: Option<T>,
}

impl<T, W: Copy> Drop for Recalling<'_, T, W> {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            self.shared.give_back(Returned::Recalled(value));
        }
        // After the return: `send` reads this flag before `to_sender`.
        self.shared.recall.store(false, Ordering::Release);
    }
}

impl<T, W: Copy> SlotReceiver<T, W> {
    /// Takes what has arrived and returns the value now here. Call it once per block.
    ///
    /// - A sent value arrives and none is here: it is taken.
    /// - A sent value arrives and one is here: `keep(&mut old, &mut new)` runs, the new value is
    ///   kept and the old one goes back as [`Returned::Replaced`].
    /// - A recall is pending and a value is here: `on_recall(&mut value)` runs, the value goes back
    ///   as [`Returned::Recalled`], and the result is `None`. A recall with no value here is
    ///   cleared.
    ///
    /// A closure that is not needed is not run. It allocates nothing, frees nothing and never
    /// waits: it pops a value only after its push has finished, and pushes at most two returns,
    /// each into room the sender's checks leave (see the notes at the top of the file).
    ///
    /// # Panics
    ///
    /// It does not panic itself. A panic in `keep` or `on_recall` goes on to the caller, and the
    /// values are where a return would have left them, so neither is dropped on this thread and
    /// the slot takes the next send:
    ///
    /// - after a panic in `keep`, the new value is here and the old one goes back as
    ///   [`Returned::Replaced`], each as far as `keep` got with it;
    /// - after a panic in `on_recall`, the value goes back as [`Returned::Recalled`] and the
    ///   recall is cleared.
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
        if let Some(new) = shared.claim() {
            let mut replacing = Replacing {
                shared,
                old: self.value.take(),
            };
            let new = self.value.insert(new);
            if let Some(old) = replacing.old.as_mut() {
                keep(old, new);
            }
        }
        if shared.recall.load(Ordering::Acquire) {
            let mut recalling = Recalling {
                shared,
                value: self.value.take(),
            };
            if let Some(value) = recalling.value.as_mut() {
                on_recall(value);
            }
        }
        self.value.as_mut()
    }

    /// Returns the value here, if any, without receiving.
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

    /// Takes the value out of the slot, so that it is destroyed when you drop it.
    ///
    /// Drop it on a control thread, because dropping may free memory. A recall pending for it is
    /// cleared at the next [`receive`](Self::receive).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// sender.send(5).unwrap();
    /// receiver.receive(|_| {}, |_, _| {});
    /// assert_eq!(receiver.take(), Some(5));
    /// assert_eq!(receiver.get_mut(), None);
    /// ```
    pub fn take(&mut self) -> Option<T> {
        self.value.take()
    }

    /// Returns why this end has no value: the reason of the last [`SlotSender::recall`].
    ///
    /// It returns `None` while this end has a value, before any recall, and after the send that
    /// follows the recall.
    ///
    /// It is one lock-free load. A send publishes its value before it clears the reason. So a
    /// `None` read after a recall means the sent value is on its way: the next
    /// [`receive`](Self::receive) finds it, unless it is recalled again. See [`slot_with_reason`]
    /// for an example.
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
        // Close after the pushes: a sender that sees `CLOSED` takes them back.
        if shared
            .state
            .compare_exchange(EMPTY, CLOSED, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            // A value is on its way. Only a recall takes it first, and no send
            // follows a recall until the receiver answers it, so the store
            // overwrites no newer send.
            if let Some(value) = shared.claim() {
                push_dropped(shared, value);
            }
            shared.state.store(CLOSED, Ordering::Release);
        }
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
