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
//! - To change a value the audio thread has not taken yet: [`SlotSender::replace_pending`].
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
// The parts.
//
// - `to_receiver`: three cells, each a `crossbeam_queue::ArrayQueue` of capacity 1 (`sync.rs`).
//   A sent value waits in one of them.
// - `to_sender`: a queue of capacity 4 that carries each `Returned`.
// - The state word (`send_state.rs`): the cell a sent value waits in, the cell the receiver is
//   taking one from, and two bits for the receiver's drop.
// - The `recall` flag, raised by a recall and lowered by the receiver once it has answered.
//
// Who may touch a cell.
//
// The sender pushes only into a cell the state does not name, and then names it as waiting. The
// receiver takes a waiting value by swapping the two names in one atomic step, so that the cell is
// now "being taken", and only then pops it; it clears the name once it has pushed back what the
// take returns. The sender pops a cell only if the state never named it, or after its own
// compare-and-swap took the name away, which the receiver's swap would have made fail.
//
// What can wait.
//
// `ArrayQueue` makes no system call and takes no lock. But its pop spins while a push into the same
// place is unfinished, and its push spins while a pop is. By the rule above no push into a cell
// ever meets a pop of it, or the reverse: the sender never chooses the cell the receiver is taking
// from, however long the receiver is preempted there, and the receiver pops a cell only after the
// sender named it, which is after the push finished. So `send`, `replace_pending`, `recall`,
// `receive` and the receiver's drop never wait for the other thread, even one that is preempted
// part way through a call. `take_back` is the exception: it spins while the receiver is part way
// through the push it pops. The receiver's push into `to_sender` could meet an unfinished
// `take_back` only if it were a fifth, which the bound below rules out.
//
// Why three cells are enough.
//
// At most two cells are in use at any moment: the one the receiver is taking from and the one the
// next value waits in. There is one receiver, so one take; and a second value waits only in place
// of the first, which `replace_pending` does by filling a third cell before it renames. So a free
// cell always exists. Fewer do not do: with two cells, a replacement during a take would have to
// push into the cell being popped, or withdraw the waiting value first and leave a block with
// nothing.
//
// Bounds on the loops.
//
// The receiver has none of its own: it takes a value with one atomic operation (`send_state.rs`
// says which instructions that is). The sender's compare-and-swap fails only if the receiver
// changed the word. While `send` has a value to name, the receiver can end the take it was in,
// begin its drop, or flip the fields with nothing waiting: it looked, a recall withdrew the
// value, and `send` read the word before the flip and the recall flag after the receiver lowered
// it. While a value waits the receiver can end the take before it, then take this one, after
// which none waits. Each happens at most once while one call runs, so each of the sender's loops
// runs a fixed number of times at most.
//
// Why four places are enough.
//
// The receiver cannot wait for room, so room must be certain. `send` is admitted only when no value
// waits, the recall flag is down, the receiver is not being dropped, and `to_sender` has at most
// one return in it, and that only during a take. (`replace_pending` causes no return: the value it
// takes out goes back from the call itself.)
//
// From an admitted send to the next one, the receiver can push at most:
//
// 1. the old value of the take that is under way, as `Replaced`;
// 2. when it takes the value just sent, the value it had, as `Replaced`;
// 3. then one of: the new value as `Recalled`; or, at the receiver's drop, as `Dropped`.
//
// A drop before step 2 pushes two, the value it has and the one that waits, both as `Dropped`, in
// place of steps 2 and 3. No other push is possible without another admitted send: a value is taken
// only after it was sent, and a recall gives back the value once. So at most three returns follow
// the one that may already be there. All four places can be used: send during a take while the
// return of an earlier one still waits, let that take and the next push theirs, and recall.
//
// Each admitted send starts the count again, having found at most one return there.
//
// The state word and the flag are cleared only after the pushes they cover, with `Release`, and
// `send` reads them with `Acquire` before it looks at `to_sender`. So it counts every return that
// is not one of the three above.
//
// The reason of a recall is one `crossbeam_utils::atomic::AtomicCell<Option<W>>`, which is why `W`
// is `Copy`. The constructor refuses at compile time a `W` for which the cell would need a lock.
//
// A recall always raises the flag, because a withdrawn send may have been a replacement and the
// receiver may have an older value to give back. A flag the receiver finds with no value to answer
// is lowered at that `receive`; no send is admitted before then.
//
// The receiver going away.
//
// Dropping the `SlotReceiver` never destroys a value through the slot. It first marks the state as
// closing, which refuses every later send and takes over a value that still waits; then it pushes
// back what it has and that value, as `Returned::Dropped`; then it marks the state closed, which is
// what `is_receiver_dropped` reads. So a `send` that overlaps the drop either returns `Ok`, and the
// value comes back as `Dropped`, or returns the value in its `Err`.
//
// The drop belongs on a control thread; a debug build panics if it runs inside a `RealtimeScope`.
// A receiver that is leaked returns nothing, so the sender must not wait for it.

#![forbid(unsafe_code)]

// `tests/slot_loom.rs` runs the shipped code under loom, over the interleavings of the two ends'
// atomics. `ArrayQueue` has no loom support, so under loom each cell is a model of one that fails
// if a push meets a pop. `to_sender` is the real queue, whose calls a model takes as one step each;
// the argument above and the stress tests, which run on two threads and count every value, cover
// it.

mod send_state;
mod sync;

use std::sync::Arc;

use crate::send_state::{AtomicSendState, ValueCell};
use crate::sync::{AtomicBool, CellQueue, Ordering};
use crossbeam_queue::ArrayQueue;
use crossbeam_utils::atomic::AtomicCell;
use tutti_rt_scope::ControlDrop;

/// The state the two ends share.
struct Shared<T, W> {
    /// The three cells a sent value travels in. The sender pushes into one the
    /// state does not name; an end pops one only after the state made it that end's.
    to_receiver: [CellQueue<T>; 3],
    /// What comes back, capacity 4 (see the notes at the top of the file): the receiver pushes,
    /// the sender pops.
    to_sender: ArrayQueue<Returned<T>>,
    /// Which cell a sent value waits in, which one the receiver is taking from, and the
    /// receiver's drop.
    state: AtomicSendState,
    /// Raised by a recall, lowered by the receiver after it answered or found nothing to answer.
    recall: AtomicBool,
    /// The reason of the last recall, until the next send.
    reason: AtomicCell<Option<W>>,
}

impl<T, W> Shared<T, W> {
    fn cell(&self, cell: ValueCell) -> &CellQueue<T> {
        &self.to_receiver[cell as usize]
    }

    /// Takes the value that waits, for the receiver. The take lasts until
    /// [`AtomicSendState::finish_take`].
    fn claim(&self) -> Option<T> {
        let cell = self.state.claim()?;
        // The cell was named after its push finished, so it has the value.
        self.cell(cell).pop()
    }

    /// Pops a value the sender pushed and the receiver cannot take: the state never named its
    /// cell, or the sender has just changed the state so that it no longer does.
    ///
    /// # Panics
    ///
    /// If the cell is empty, which would mean another end popped it. Only the receiver pops
    /// besides the sender, and only a cell the state named when it claimed it.
    fn pop_unclaimed_value(&self, cell: ValueCell) -> T {
        self.cell(cell)
            .pop()
            .expect("a cell only the sender can pop still has its value")
    }

    /// Pushes a return. The caller is the receiver.
    fn give_back(&self, returned: Returned<T>) {
        // Four places are enough: see "Why four places are enough" at the top of the file.
        if self.to_sender.push(returned).is_err() {
            unreachable!("a send is admitted only with room for all that can follow it");
        }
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
            to_receiver: std::array::from_fn(|_| CellQueue::new()),
            to_sender: ArrayQueue::new(4),
            state: AtomicSendState::new(),
            recall: AtomicBool::new(false),
            reason: AtomicCell::new(None),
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
    /// A send is accepted as soon as the receiver has begun to take the last one, even before
    /// that `receive` has returned. The value waits for the block after.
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
    /// ends its take (`Release`), and `is_pending` loads that with `Acquire`. So once it is
    /// `false`, step 2 finds the return.
    ///
    /// If you drain first and check after, the receiver can receive between the two. The return is
    /// then waiting while `is_pending` is `false`, and `send` is refused.
    ///
    /// After steps 1 and 2 the receiver pushes nothing more until the next send, unless a recall is
    /// raised. A recall raised after `is_pending` became `false` is answered at the next `receive`
    /// with a [`Returned::Recalled`]; until then `send` is refused. Drain again and retry.
    ///
    /// While the last value still waits, use [`replace_pending`](Self::replace_pending) instead.
    ///
    /// # Errors
    ///
    /// Returns `Err(value)`, and changes nothing, if:
    ///
    /// - an earlier send still waits for the receiver;
    /// - a returned value has not been [taken back](Self::take_back). While the receiver is taking
    ///   the last send, one returned value may still wait;
    /// - a recall is pending, which lasts until the receiver's next `receive`, even after it
    ///   withdrew a send;
    /// - the receiver has been dropped, or is being dropped.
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
        // The state and the flag first, with `Acquire`, then the queue: each is cleared after the
        // pushes it covers, so a cleared one shows them.
        let mut state = shared.state.load();
        // While the receiver takes the last one, what it gives back for it may already be here.
        let room = usize::from(state.taking_cell().is_some());
        if state.is_closing()
            || state.sent_cell().is_some()
            || shared.recall.load(Ordering::Acquire)
            || shared.to_sender.len() > room
        {
            return Err(value);
        }
        // Named by nothing, and only this end can name a cell, so it stays this end's and empty.
        let cell = ValueCell::other_than(None, state.taking_cell());
        shared.cell(cell).push(value)?;
        // Fails only if the receiver changed the word meanwhile: it ended a take, it flipped the
        // fields for a value that a recall withdrew after it looked, or it is being dropped. None
        // happens twice, so the loop ends.
        while let Err(found) = shared
            .state
            .compare_exchange(state, state.with_sent_cell(Some(cell)))
        {
            if found.is_closing() {
                return Err(shared.pop_unclaimed_value(cell));
            }
            state = found;
        }
        // After the state: a receiver that reads no reason finds the value.
        shared.reason.store(None);
        Ok(())
    }

    /// Puts `value` in the place of a sent value that waits, and returns that one.
    ///
    /// Use it when the value you sent is out of date before the audio thread has taken it. The
    /// receiver finds one of the two at every moment, so no block passes between them with
    /// nothing sent, as one could after [`recall`](Self::recall) and [`send`](Self::send).
    ///
    /// The returned value was never received: no closure of [`receive`](SlotReceiver::receive)
    /// ran on it, and it does not come back through [`take_back`](Self::take_back).
    ///
    /// # Errors
    ///
    /// Returns `value` back, and changes nothing, if no sent value waits: none was sent, the
    /// receiver took it or is taking it, a recall withdrew it, or the receiver is dropped or
    /// being dropped. To send then, see [Sending the newest value](#sending-the-newest-value).
    ///
    /// # Sending the newest value
    ///
    /// To have the audio thread get the newest value, whether or not it took the last one,
    /// replace; if that is refused, wait for the take to end, take back what returned, and send:
    ///
    /// ```
    /// use tutti_rt_slot::{SlotSender, slot};
    ///
    /// fn send_newest<T>(sender: &mut SlotSender<T>, value: T) -> Result<(), T> {
    ///     let value = match sender.replace_pending(value) {
    ///         Ok(_stale) => return Ok(()),
    ///         Err(value) => value,
    ///     };
    ///     // Nothing waits. If the audio thread is in the middle of taking the last value, this
    ///     // lasts until that `receive` has given back what it replaced.
    ///     while sender.is_pending() {
    ///         std::thread::yield_now();
    ///     }
    ///     while sender.take_back().is_some() {} // destroyed here, on the control thread
    ///     sender.send(value)
    /// }
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// assert_eq!(send_newest(&mut sender, 1), Ok(())); // the first: sent
    /// assert_eq!(send_newest(&mut sender, 2), Ok(())); // 1 still waits: replaced
    /// receiver.receive(|_| {}, |_, _| {});
    /// assert_eq!(send_newest(&mut sender, 3), Ok(())); // 2 was taken: sent
    /// assert_eq!(receiver.receive(|_| {}, |_, _| {}), Some(&mut 3));
    /// ```
    ///
    /// A program that also recalls values, or wants them back from a dropped receiver, uses what
    /// `take_back` returns here instead of dropping it.
    ///
    /// The `send` at the end is still refused while a [recall](Self::recall) is pending, until the
    /// receiver's next `receive`, and once the receiver is being dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_slot::slot;
    ///
    /// let (mut sender, mut receiver) = slot::<u32>();
    /// assert_eq!(sender.replace_pending(1), Err(1)); // nothing was sent
    /// sender.send(1).unwrap();
    /// assert_eq!(sender.replace_pending(2), Ok(1)); // 1 never reaches the audio thread
    /// assert_eq!(receiver.receive(|_| {}, |_, _| {}), Some(&mut 2));
    /// assert_eq!(sender.replace_pending(3), Err(3)); // 2 was taken
    /// ```
    pub fn replace_pending(&mut self, value: T) -> Result<T, T> {
        let shared = &*self.shared;
        let mut value = value;
        let mut state = shared.state.load();
        // The receiver ends a take once while a value waits; anything else it does leaves none
        // waiting. So this goes round at most twice.
        while let Some(old_cell) = state.sent_cell() {
            let new_cell = ValueCell::other_than(Some(old_cell), state.taking_cell());
            shared.cell(new_cell).push(value)?;
            match shared
                .state
                .compare_exchange(state, state.with_sent_cell(Some(new_cell)))
            {
                Ok(()) => return Ok(shared.pop_unclaimed_value(old_cell)),
                Err(found) => state = found,
            }
            value = shared.pop_unclaimed_value(new_cell);
        }
        Err(value)
    }

    /// Asks for the value back.
    ///
    /// A send that still waits is withdrawn and returned here at once. A value the receiver has,
    /// or is taking, comes back through [`take_back`](Self::take_back) after its next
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
        // Either this or the receiver's claim gets a waiting value, never both. As in
        // `replace_pending`, this goes round at most twice.
        let mut withdrawn = None;
        let mut state = shared.state.load();
        while let Some(cell) = state.sent_cell() {
            match shared
                .state
                .compare_exchange(state, state.with_sent_cell(None))
            {
                Ok(()) => {
                    withdrawn = Some(shared.pop_unclaimed_value(cell));
                    break;
                }
                Err(found) => state = found,
            }
        }
        // After the reason, so a receiver that sees the flag reads it (`Release`).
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

    /// Returns `true` while a sent value waits for the receiver or is being taken by it.
    ///
    /// It is `false` once the [`receive`](SlotReceiver::receive) that took the value has pushed
    /// back what it replaced, once [`recall`](Self::recall) has withdrawn it, or once the
    /// receiver is dropped. A [`send`](Self::send) can be accepted while this is `true`, during a
    /// take.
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
        let state = self.shared.state.load();
        !state.is_closed() && state.has_named_cell()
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
        self.shared.state.load().is_closed()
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
        // After the pop and the return.
        self.shared.state.finish_take();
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
    /// waits. However often the sender replaces meanwhile, it takes the value that waits with one
    /// atomic operation. A value sent or replaced during the call is received by this one or the
    /// next.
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
        // `Acquire`: the recall's reason, and the withdrawal it made, are visible after it.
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
        // From here no send is accepted, and a value that still waited is this end's.
        let waiting = shared.state.begin_close();
        if let Some(value) = self.value.take() {
            shared.give_back(Returned::Dropped(value));
        }
        if let Some(cell) = waiting
            && let Some(value) = shared.cell(cell).pop()
        {
            shared.give_back(Returned::Dropped(value));
        }
        // After the pushes: a sender that sees the receiver dropped finds them.
        shared.state.finish_close();
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
