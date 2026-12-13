//! Move one value between a control thread and the audio thread, without a lock.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **control
//! thread** is any other thread, where all of that is fine. A **block** is one
//! call of the audio callback.
//!
//! The control thread calls [`Handoff::lend`] to give the audio thread an object
//! (for example a synth voice); the audio thread's [`AudioEnd::poll`], called
//! once per block, receives it. [`Handoff::recall`] asks for it back; the audio
//! thread's next `poll` returns it, after running the closure you pass to `poll`
//! on it (for example, to stop a processor), and [`Handoff::take`] collects it.
//! At any moment the value is in exactly one place, and neither thread waits for
//! the other: until the other side polls, the audio thread renders without the
//! value and the control thread keeps asking. Create the pair with [`handoff`].
//!
//! # Examples
//!
//! ```
//! use std::sync::atomic::{AtomicBool, Ordering};
//! use tutti_rt_handoff::{Handback, handoff};
//!
//! struct Voice {
//!     gain: f32,
//!     stopped: bool,
//! }
//!
//! let (mut control, mut audio) = handoff::<Voice>();
//! let running = AtomicBool::new(false);
//!
//! std::thread::scope(|scope| {
//!     scope.spawn(|| {
//!         // The audio thread polls between blocks until it holds the voice...
//!         while audio.poll(|_| {}).is_none() {
//!             std::thread::yield_now();
//!         }
//!         running.store(true, Ordering::Release);
//!         // ...and until a recall makes it hand the voice back, after `stop`.
//!         while audio.poll(|voice| voice.stopped = true).is_some() {
//!             std::thread::yield_now();
//!         }
//!     });
//!
//!     control.lend(Voice { gain: 0.5, stopped: false }).ok().expect("the slot is empty");
//!     while !running.load(Ordering::Acquire) {
//!         std::thread::yield_now();
//!     }
//!     assert!(control.recall(()).is_none(), "the audio end holds it");
//!     let voice = loop {
//!         if let Some(back) = control.take() {
//!             break back;
//!         }
//!         std::thread::yield_now();
//!     };
//!     let Handback::Recalled(voice) = voice else { panic!("answered a recall") };
//!     assert!(voice.stopped);
//!     assert_eq!(voice.gain, 0.5);
//! });
//! ```
//!
//! # Implementation notes
//!
//! ## The protocol
//!
//! One slot and one state word. The word holds who owns the slot (empty, being
//! written by either side, offered to the audio end, returned to the control
//! end) and a recall bit.
//!
//! - A side writes the slot only after a compare-exchange took it from empty
//!   to its own busy state (`Acquire`), and publishes with a `Release`
//!   read-modify-write that names the reader. An offer is moved out only
//!   after a compare-exchange took it from offered to the taker's busy state,
//!   because two sides may want it (the audio end, and a recall withdrawing
//!   it); a returned value has one taker, so an `Acquire` load suffices. The
//!   taker then empties the slot with a `Release` read-modify-write, so the
//!   next writer's claim is ordered after the move.
//! - Every change of the slot field is a read-modify-write that keeps every
//!   other bit, so a recall raised meanwhile is never lost, nor the marks the
//!   audio end leaves as it goes (below).
//! - A recall of a value still on offer cancels the offer at once (the control
//!   end takes it back without the audio end); every recall raises the bit,
//!   which the audio end clears when it returns the value it holds. Only the audio
//!   end clears the bit: when it returns the value, or at a poll where it holds
//!   none (a stale recall). A lend is refused while the bit is raised, so a
//!   recall is never erased while the value it asks for still runs.
//!
//! The ends are `&mut self` and not `Clone`, so each side is one thread at a
//! time. The protocol does not trust the caller to lend only what the audio
//! end lacks: a lend while a value is still in the slot is refused (it comes
//! back in the `Err`), and the audio end returns into an empty slot only. No
//! interleaving hands out a value twice or drops one in the slot; a value in
//! the slot when both ends are gone drops with the last of them.
//!
//! ## The audio end going away
//!
//! If the [`AudioEnd`] is dropped while it holds a value, the value is not
//! destroyed on the audio thread: [`Handoff::take`] returns it as
//! [`Handback::Dropped`], as it was (the closure given to `poll` is not run).
//! The slot may be busy or on offer at that moment and a drop cannot come back
//! later, so the value goes to a second cell, the *orphan*, which only the
//! dropping end writes, once, and only the control end reads, after the
//! `Acquire` load that shows it written. The same
//! drop marks the audio end gone: a later [`lend`](Handoff::lend) is refused,
//! since nothing would take the offer, and an offer already in the slot is
//! withdrawn by [`recall`](Handoff::recall) as any other. An orphan nobody took
//! drops with the last end. An audio end that is leaked returns nothing: the
//! control end must not wait for it.
//!
//! ## Why the value is away
//!
//! A handoff made with [`handoff_with_reason`] lets a recall carry a reason `W`
//! (any [`AtomicWord`], such as a fieldless enum: "sample rate changed"); the
//! audio thread reads it with [`AudioEnd::away`]. [`recall`](Handoff::recall)
//! stores the reason in the *away cell*, one [`AtomicCell`] that holds the reason
//! or none, also when it withdraws an unlent offer. The cell is the one reading
//! of whether the value is away and why: a lend clears it after the offer is
//! published, and [`set_reason`](Handoff::set_reason) replaces a reason it holds. The
//! audio end reads it with [`AudioEnd::away`], one load, so it never sees a mark
//! without its reason. A read that finds the cell clear after a recall finds
//! the lent value on offer at its next poll. The audio end never writes the
//! cell: when it clears a stale recall at a poll, the reason stays readable
//! through `away` until the next lend. A reason read is one a recall or a
//! `set_reason` wrote.
//!
//! The protocol is checked with the loom model checker.

use std::mem::MaybeUninit;

use tutti_rt_atomic_cell::{AtomicCell, AtomicWord};
use tutti_rt_scope::ControlDrop;

use crate::sync::{Arc, AtomicU32, Ordering, UnsafeCell};

mod sync;

/// The slot field of the state word.
const SLOT: u32 = 0b111;
/// Nothing in the slot; either side may claim it.
const EMPTY: u32 = 0;
/// The control end is writing the slot, or moving a withdrawn offer out.
const MAIN_BUSY: u32 = 1;
/// A value on offer to the audio end.
const OFFERED: u32 = 2;
/// The audio end is writing the slot, or moving an offer out.
const RT_BUSY: u32 = 3;
/// A value returned to the control end.
const RETURNED: u32 = 4;
/// The control end asked for the audio end's value back.
const RECALL: u32 = 0b1000;
/// The audio end was dropped. Set once, by its drop; never cleared.
const GONE: u32 = 0b1_0000;
/// The orphan cell holds the value the audio end held when it was dropped. Set
/// by that drop, cleared by the control end when it takes the value.
const ORPHAN: u32 = 0b10_0000;

/// Why the value is away, or that it is not: the reason of the last recall until
/// the next lend. One [`AtomicCell`] word, so a reader sees a reason and the
/// mark that it is away together.
#[derive(Clone, Copy)]
struct Away<W>(Option<W>);

/// `None` is word `0` and a reason is its word plus one.
impl<W: AtomicWord> AtomicWord for Away<W> {
    fn to_word(self) -> u64 {
        self.0.map_or(0, |why| {
            why.to_word()
                .checked_add(1)
                .expect("a reason that encodes to u64::MAX has no word beside none")
        })
    }

    fn from_word(word: u64) -> Option<Self> {
        match word.checked_sub(1) {
            None => Some(Self(None)),
            Some(why) => W::from_word(why).map(|why| Self(Some(why))),
        }
    }
}

struct Shared<T, W: AtomicWord> {
    state: AtomicU32,
    /// Written by the control end alone: by a recall before it raises
    /// [`RECALL`], cleared by a lend once its offer is published.
    away: AtomicCell<Away<W>>,
    slot: UnsafeCell<MaybeUninit<T>>,
    /// What the audio end held when it was dropped, while [`ORPHAN`] is set.
    orphan: UnsafeCell<MaybeUninit<T>>,
}

// SAFETY: the slot is reached only by the side whose compare-exchange or
// `Acquire` load the state word names as its owner (module docs), so no two
// threads touch it at once, and a value crosses threads only by moving: `T:
// Send` is all that needs. The orphan cell is written by the audio end's drop
// alone, before it sets `ORPHAN`, and read by the control end alone, after it
// saw the bit.
unsafe impl<T: Send, W: AtomicWord> Sync for Shared<T, W> {}

impl<T, W: AtomicWord> Drop for Shared<T, W> {
    fn drop(&mut self) {
        // `&mut self`: both ends are gone, so nothing else reads the word.
        let held = matches!(
            self.state.load(Ordering::Acquire) & SLOT,
            OFFERED | RETURNED
        );
        if held {
            self.slot.with_mut(|slot| {
                // SAFETY: an offered or returned slot holds a value its writer
                // initialized and no reader took (a reader empties the field
                // after it moves the value out).
                unsafe { (*slot).assume_init_drop() }
            });
        }
        if self.state.load(Ordering::Acquire) & ORPHAN != 0 {
            self.orphan.with_mut(|orphan| {
                // SAFETY: the bit is set only after the audio end's drop wrote
                // the cell, and cleared by the control end when it moved the
                // value out; set here, the value is initialized and untaken.
                unsafe { (*orphan).assume_init_drop() }
            });
        }
    }
}

impl<T, W: AtomicWord> Shared<T, W> {
    /// Claims an empty slot for writing as `busy`, keeping every other bit.
    /// `false` if the slot is not empty, or, for a `lend`, if a recall is raised
    /// or the audio end is gone. The refusal and the claim are one
    /// compare-exchange of the whole word, so an audio end that goes between
    /// the two is seen.
    fn claim(&self, busy: u32, lend: bool) -> bool {
        let mut seen = self.state.load(Ordering::Relaxed);
        loop {
            if seen & SLOT != EMPTY || (lend && seen & (RECALL | GONE) != 0) {
                return false;
            }
            match self.state.compare_exchange_weak(
                seen,
                (seen & !SLOT) | busy,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(now) => seen = now,
            }
        }
    }

    /// Claims an offered slot as `busy`, to move its value out, keeping every
    /// other bit. `false` if nothing is on offer (or the other side claimed
    /// it first).
    fn take_offer(&self, busy: u32) -> bool {
        let mut seen = self.state.load(Ordering::Relaxed);
        while seen & SLOT == OFFERED {
            match self.state.compare_exchange_weak(
                seen,
                (seen & !SLOT) | busy,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(now) => seen = now,
            }
        }
        false
    }

    /// Sets the slot field to `to`, keeping every other bit, or clearing the
    /// recall with `clear_recall`: one read-modify-write, so the other side
    /// never sees the field between this side's states. `Release` (and
    /// `Acquire`, for the bits it keeps).
    fn set_slot(&self, to: u32, clear_recall: bool) {
        let keep = if clear_recall {
            !(SLOT | RECALL)
        } else {
            !SLOT
        };
        let mut seen = self.state.load(Ordering::Relaxed);
        while let Err(now) = self.state.compare_exchange_weak(
            seen,
            (seen & keep) | to,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            seen = now;
        }
    }

    /// Clears a raised recall unless an offer is in the slot (the audio end
    /// takes that first). One read-modify-write; it publishes nothing, so
    /// `Relaxed`.
    fn clear_stale_recall(&self) {
        let mut seen = self.state.load(Ordering::Relaxed);
        while seen & RECALL != 0 && seen & SLOT != OFFERED {
            match self.state.compare_exchange_weak(
                seen,
                seen & !RECALL,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(now) => seen = now,
            }
        }
    }

    /// Moves `value` into a slot this side claimed.
    fn write(&self, value: T) {
        self.slot.with_mut(|slot| {
            // SAFETY: the caller claimed the slot (it is busy as this side),
            // so no other thread reaches it, and it holds no value (a claim
            // succeeds only from empty).
            unsafe { (*slot).write(value) };
        });
    }

    /// Moves the value out of a slot this side owns.
    fn read(&self) -> T {
        self.slot.with_mut(|slot| {
            // SAFETY: the caller claimed an offered slot with an `Acquire`
            // compare-exchange, or saw it returned to it (it has no other
            // taker) with an `Acquire` load, so the writer's `Release` publish
            // happened before, the value is initialized, and this side is the
            // only one reaching it until it empties the field.
            unsafe { (*slot).assume_init_read() }
        })
    }
}

/// How a value came back to the control end ([`Handoff::take`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Handback<T> {
    /// The audio thread returned the value in answer to a recall, after running
    /// the closure given to `poll` on it.
    Recalled(T),
    /// The [`AudioEnd`] was dropped while it held the value; the closure given
    /// to `poll` was not run on it.
    Dropped(T),
}

impl<T> Handback<T> {
    /// Returns the value, whichever way it came back.
    pub fn into_inner(self) -> T {
        match self {
            Self::Recalled(value) | Self::Dropped(value) => value,
        }
    }
}

/// The half of a [`handoff`] used by a control thread: it lends the value,
/// recalls it and takes it back.
pub struct Handoff<T, W: AtomicWord = ()> {
    shared: Arc<Shared<T, W>>,
}

impl<T, W: AtomicWord> std::fmt::Debug for Handoff<T, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handoff").finish_non_exhaustive()
    }
}

/// The half of a [`handoff`] used by the audio thread: it holds the value it was
/// lent and trades it at [`poll`](Self::poll), once per block.
///
/// Drop it on a control thread; a debug build panics if it is dropped inside an
/// `RtScope`. A value it holds then goes back to the control end as it is, which
/// [`Handoff::take`] returns as [`Handback::Dropped`]: this end never destroys
/// what it was lent. To have the value destroyed, take it out first with
/// [`take_held`](Self::take_held).
pub struct AudioEnd<T, W: AtomicWord = ()> {
    _control: ControlDrop<Self>,
    shared: Arc<Shared<T, W>>,
    held: Option<T>,
}

/// Creates a handoff and returns its two ends: the [`Handoff`] for a control
/// thread and the [`AudioEnd`] for the audio thread.
///
/// It allocates, on the calling (control) thread; neither end allocates after
/// it. `T: Send` because the value moves between threads. Its recalls carry no
/// reason: [`handoff_with_reason`] is the pair whose recalls give one.
///
/// # Examples
///
/// ```
/// use tutti_rt_handoff::{Handback, handoff};
///
/// let (mut control, mut audio) = handoff::<String>();
/// control.lend("voice".to_owned()).unwrap();
/// assert_eq!(audio.poll(|_| {}).map(|v| v.as_str()), Some("voice")); // next block
/// assert!(control.recall(()).is_none()); // the audio end holds it
/// assert!(audio.poll(|v| v.push('!')).is_none()); // handed back after the closure
/// assert_eq!(control.take(), Some(Handback::Recalled("voice!".to_owned())));
/// ```
#[must_use]
pub fn handoff<T: Send>() -> (Handoff<T>, AudioEnd<T>) {
    ends()
}

/// Creates a handoff whose recalls carry a reason `W` ([`Handoff::recall`] writes
/// it, [`AudioEnd::away`] reads it).
///
/// It allocates, on the calling (control) thread; neither end allocates after
/// it.
///
/// # Examples
///
/// ```
/// use tutti_rt_atomic_cell::AtomicWord;
/// use tutti_rt_handoff::handoff_with_reason;
///
/// #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
/// enum Why { RateChanged }
///
/// let (mut control, mut audio) = handoff_with_reason::<u32, Why>();
/// control.lend(1).unwrap();
/// audio.poll(|_| {});
/// control.recall(Why::RateChanged);
/// assert!(audio.poll(|_| {}).is_none()); // handed back
/// assert_eq!(audio.away(), Some(Why::RateChanged));
/// ```
#[must_use]
pub fn handoff_with_reason<T: Send, W: AtomicWord>() -> (Handoff<T, W>, AudioEnd<T, W>) {
    ends()
}

/// The two ends over one new shared state; `Send` is the caller's to ask (a
/// unit test's value stays on its thread).
fn ends<T, W: AtomicWord>() -> (Handoff<T, W>, AudioEnd<T, W>) {
    let shared = Arc::new(Shared {
        state: AtomicU32::new(EMPTY),
        away: AtomicCell::new(Away(None)),
        slot: UnsafeCell::new(MaybeUninit::uninit()),
        orphan: UnsafeCell::new(MaybeUninit::uninit()),
    });
    (
        Handoff {
            shared: Arc::clone(&shared),
        },
        AudioEnd {
            _control: ControlDrop::new(),
            shared,
            held: None,
        },
    )
}

impl<T, W: AtomicWord> Handoff<T, W> {
    /// Offers `value` to the audio end, which takes it at its next poll.
    ///
    /// # Errors
    ///
    /// Returns `Err(value)` if an earlier offer has not been taken by the audio
    /// thread, a returned value has not yet been [`take`](Self::take)n, a recall
    /// is pending, or the audio end was dropped
    /// ([`audio_end_gone`](Self::audio_end_gone)): nothing would take the offer.
    /// A lend never clears a recall: the audio end may still hold the value the
    /// recall asks for. The audio end clears a recall it has nothing for at its
    /// next poll, so try again after the next [`take`](Self::take) or after the
    /// audio thread's next `poll` (typically the next block).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_handoff::handoff;
    ///
    /// let (mut control, mut audio) = handoff::<u32>();
    /// assert!(control.lend(1).is_ok());
    /// assert_eq!(control.lend(2), Err(2)); // the first is still on offer
    /// assert_eq!(audio.poll(|_| {}), Some(&mut 1));
    /// ```
    pub fn lend(&mut self, value: T) -> Result<(), T> {
        if !self.shared.claim(MAIN_BUSY, true) {
            return Err(value);
        }
        self.shared.write(value);
        self.shared.set_slot(OFFERED, false);
        // After the offer is published: an audio end that reads the cell
        // clear (`Acquire`) finds the offer at its next poll.
        self.shared.away.store(Away(None));
        Ok(())
    }

    /// Asks for the value back, and returns it at once if it is still on offer.
    ///
    /// A value still on offer is withdrawn and returned here. A value the audio
    /// end holds comes back through [`take`](Self::take) after the audio
    /// thread's next poll; this call returns `None` in that case. Once the audio
    /// end is gone a recall with nothing on offer stays raised, which changes
    /// nothing: a lend is refused for the end being gone.
    ///
    /// The recall is raised even when it withdraws an offer: the audio end may
    /// hold an earlier value (a lend made while it held one waits on offer), and
    /// that value comes back too. An audio end that holds none clears the recall
    /// at its next poll, so a lend after a withdrawal is refused until then.
    ///
    /// `why` is what [`AudioEnd::away`] returns from now until the next lend,
    /// whether the value is withdrawn here or asked back from the audio end. It
    /// is stored before the recall is raised, so an audio end that returns the
    /// value at a poll the recall reached reads it.
    pub fn recall(&mut self, why: W) -> Option<T> {
        self.shared.away.store(Away(Some(why)));
        let withdrawn = self.shared.take_offer(MAIN_BUSY).then(|| {
            let value = self.shared.read();
            self.shared.set_slot(EMPTY, false);
            value
        });
        self.shared.state.fetch_or(RECALL, Ordering::Release);
        withdrawn
    }

    /// Replaces the reason of the pending recall. Does nothing if no recall is
    /// pending (never recalled, or a lend since), so a reason never outlives the
    /// lend that cleared it.
    ///
    /// The value may be on the audio end, in flight or here; nothing is lent or
    /// recalled by this call.
    ///
    /// The control end alone writes the cell, so the read and the store cannot
    /// interleave with a lend or a recall.
    pub fn set_reason(&mut self, why: W) {
        if self.shared.away.load().0.is_some() {
            self.shared.away.store(Away(Some(why)));
        }
    }

    /// Returns the value the audio thread handed back, if there is one:
    /// [`Handback::Recalled`] if it answered a recall, [`Handback::Dropped`] if
    /// the [`AudioEnd`] was dropped while holding it.
    ///
    /// The two cannot both be waiting: an audio end that returned its value holds
    /// none to leave behind. One that answered a recall and was then dropped
    /// yields `Recalled`, with [`audio_end_gone`](Self::audio_end_gone) true.
    pub fn take(&mut self) -> Option<Handback<T>> {
        let state = self.shared.state.load(Ordering::Acquire);
        if state & SLOT == RETURNED {
            let value = self.shared.read();
            self.shared.set_slot(EMPTY, false);
            return Some(Handback::Recalled(value));
        }
        if state & ORPHAN != 0 {
            let value = self.shared.orphan.with_mut(|orphan| {
                // SAFETY: the audio end's drop wrote the cell and then set the
                // bit with `Release`, which the `Acquire` load above saw; that
                // end is gone and wrote it once, and this end is the only
                // reader, so the value is initialized and no one else reaches
                // it. The bit is cleared below, so it is moved out once.
                unsafe { (*orphan).assume_init_read() }
            });
            self.shared.state.fetch_and(!ORPHAN, Ordering::Release);
            return Some(Handback::Dropped(value));
        }
        None
    }

    /// Returns `true` if the audio end was dropped. A lend is refused from then
    /// on, and what that end held, if anything, is returned by
    /// [`take`](Self::take).
    #[must_use]
    pub fn audio_end_gone(&self) -> bool {
        self.shared.state.load(Ordering::Acquire) & GONE != 0
    }
}

impl<T, W: AtomicWord> AudioEnd<T, W> {
    /// Trades values with the control thread. Call it once per block.
    ///
    /// If the control thread has offered a value and this end holds none, it
    /// takes it. If a recall is pending, it calls `last` on the value it holds
    /// and returns the value to the control thread. Returns a mutable reference
    /// to the value it holds now, if any.
    ///
    /// It does not allocate, lock or wait: a few atomic operations and at most
    /// one move each way, and it drops nothing (a value leaves only into the
    /// slot).
    ///
    /// `last` must not panic: it runs with the slot claimed, which an unwind
    /// would leave claimed, and the value would drop in it.
    pub fn poll(&mut self, last: impl FnOnce(&mut T)) -> Option<&mut T> {
        let state = self.shared.state.load(Ordering::Acquire);
        if self.held.is_none() && state & SLOT == OFFERED {
            // Claimed, not just seen: a recall may be withdrawing the same
            // offer, and only one of the two may move it out.
            if self.shared.take_offer(RT_BUSY) {
                self.held = Some(self.shared.read());
                self.shared.set_slot(EMPTY, false);
            }
        } else if state & RECALL != 0 {
            if self.held.is_some() {
                if self.shared.claim(RT_BUSY, false)
                    && let Some(mut value) = self.held.take()
                {
                    last(&mut value);
                    self.shared.write(value);
                    self.shared.set_slot(RETURNED, true);
                }
            } else {
                // A recall with nothing here to answer it (raised when nothing
                // was lent, or again after a return): cleared, so the next lend
                // is not refused for it. Only here, where it is known that no
                // value is held.
                self.shared.clear_stale_recall();
            }
        }
        self.held.as_mut()
    }

    /// Returns why this end has no value: the reason of the last
    /// [`Handoff::recall`] (or [`set_reason`](Handoff::set_reason)), until a lend
    /// follows it. `None` while this end holds a value, and before any recall or
    /// after the lend that answers it.
    ///
    /// It is one `Acquire` load. A lend publishes its offer before it
    /// clears the cell, so a `None` read after a recall means the lend's value
    /// is on offer: the next [`poll`](Self::poll) finds it, unless it was
    /// recalled again.
    #[must_use]
    pub fn away(&self) -> Option<W> {
        if self.held.is_some() {
            return None;
        }
        self.shared.away.load().0
    }

    /// Returns a mutable reference to the value this end holds, if any, without
    /// exchanging it with the control thread.
    pub fn held(&mut self) -> Option<&mut T> {
        self.held.as_mut()
    }

    /// Removes the value from the handoff and returns it to you, so it is
    /// destroyed when you drop it. Call it on a control thread (dropping may free
    /// memory).
    pub fn take_held(&mut self) -> Option<T> {
        self.held.take()
    }
}

impl<T, W: AtomicWord> Drop for AudioEnd<T, W> {
    fn drop(&mut self) {
        let mut marks = GONE;
        if let Some(value) = self.held.take() {
            self.shared.orphan.with_mut(|orphan| {
                // SAFETY: this drop is the cell's only writer and runs once,
                // and the control end reads it only after it saw `ORPHAN`,
                // which is set below: no other thread reaches the cell here,
                // and it holds no value.
                unsafe { (*orphan).write(value) };
            });
            marks |= ORPHAN;
        }
        // `Release`: publishes the orphan to the control end's `Acquire` load.
        self.shared.state.fetch_or(marks, Ordering::Release);
    }
}

impl<T, W: AtomicWord> std::fmt::Debug for AudioEnd<T, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioEnd")
            .field("holds", &self.held.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, not(loom)))]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
