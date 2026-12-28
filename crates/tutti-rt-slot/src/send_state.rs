//! The state word of a slot: which cell a sent value waits in, which cell the receiver is taking
//! one from, and whether the receiver is going away.

use crate::sync::{AtomicU8, Ordering};

/// One of the three cells a sent value travels in.
///
/// Three are enough. The state names at most two cells in use, the one the receiver is taking from
/// and the one the next value waits in, and a replacement needs an empty third to put its value in
/// before it renames. With two, a replacement during a take would have to push into the cell the
/// receiver is popping, which spins while that pop is unfinished, or withdraw the waiting value
/// first and leave a block with none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ValueCell {
    First,
    Second,
    Third,
}

impl ValueCell {
    /// A cell that is neither of the two.
    pub(crate) fn other_than(one: Option<Self>, another: Option<Self>) -> Self {
        let is_free = |cell| one != Some(cell) && another != Some(cell);
        if is_free(Self::First) {
            Self::First
        } else if is_free(Self::Second) {
            Self::Second
        } else {
            Self::Third
        }
    }

    /// The two bits that name `cell` in a field; 0 names none.
    fn to_bits(cell: Option<Self>) -> u8 {
        match cell {
            None => 0,
            Some(Self::First) => 1,
            Some(Self::Second) => 2,
            Some(Self::Third) => 3,
        }
    }

    fn from_bits(bits: u8) -> Option<Self> {
        match bits & CELL_FIELD_MASK {
            1 => Some(Self::First),
            2 => Some(Self::Second),
            3 => Some(Self::Third),
            _ => None,
        }
    }
}

// The byte, from its highest bit:
//
//            7          6       5    4       3 2            1 0
//     FIELDS_SWAPPED  CLOSED  CLOSING  -   second field   first field
//
// A field holds 0 for no cell, or 1 to 3 for a cell. With `FIELDS_SWAPPED` clear the first field
// is the cell that waits and the second the cell being taken; with it set, the other way round.
//
// The receiver takes a sent value by flipping `FIELDS_SWAPPED`, which turns "the cell that
// waits" into "the cell being taken" in one step. The other two bits are the receiver's drop.
//
// It flips by adding the bit, not by exclusive or. x86-64 has one instruction for an addition
// that returns what it found (`lock xadd`) and none for a bit operation that does, which becomes
// a loop around compare-and-swap that a busy sender can send round again and again. The bit has
// to be the top one: added there it carries out of the byte, so no other bit changes. Anywhere
// lower, the second flip would carry into the bit above.
//
// Of the receiver's other changes, those in `receive` use no result, which x86-64 also does in
// one instruction. `begin_close` uses its result and may loop; it is the receiver's drop, which
// is not on the audio thread. Processors without such instructions, ARM without LSE among them,
// make a load-linked, store-conditional loop of each of these.
const CELL_FIELD_MASK: u8 = 0b11;
const SECOND_FIELD_SHIFT: u8 = 2;
const CLOSING_BIT: u8 = 1 << 5;
const CLOSED_BIT: u8 = 1 << 6;
/// The top bit, so that adding it flips it and nothing else.
const FIELDS_SWAPPED_BIT: u8 = 1 << 7;
const _: () = assert!(FIELDS_SWAPPED_BIT.wrapping_add(FIELDS_SWAPPED_BIT) == 0);

/// One reading of the state word.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SendState(u8);

impl SendState {
    /// No value waits, none is being taken, and the receiver is there.
    const EMPTY: Self = Self(0);

    fn sent_shift(self) -> u8 {
        if self.0 & FIELDS_SWAPPED_BIT == 0 {
            0
        } else {
            SECOND_FIELD_SHIFT
        }
    }

    fn taking_shift(self) -> u8 {
        SECOND_FIELD_SHIFT - self.sent_shift()
    }

    /// The cell a sent value waits in, neither taken nor withdrawn. None once the receiver's
    /// drop has begun, which makes that value the receiver's.
    pub(crate) fn sent_cell(self) -> Option<ValueCell> {
        if self.is_closing() {
            return None;
        }
        ValueCell::from_bits(self.0 >> self.sent_shift())
    }

    /// The cell the receiver is taking a value from.
    pub(crate) fn taking_cell(self) -> Option<ValueCell> {
        ValueCell::from_bits(self.0 >> self.taking_shift())
    }

    /// Either field names a cell: a sent value is not yet with the receiver, or not yet given
    /// back by its drop. Unlike [`Self::sent_cell`] it answers the same once the drop has begun.
    pub(crate) fn has_named_cell(self) -> bool {
        self.0 & (CELL_FIELD_MASK | (CELL_FIELD_MASK << SECOND_FIELD_SHIFT)) != 0
    }

    /// The same state with `cell` as the one that waits.
    pub(crate) fn with_sent_cell(self, cell: Option<ValueCell>) -> Self {
        let shift = self.sent_shift();
        Self((self.0 & !(CELL_FIELD_MASK << shift)) | (ValueCell::to_bits(cell) << shift))
    }

    /// The receiver's drop has begun: nothing more is accepted.
    pub(crate) fn is_closing(self) -> bool {
        self.0 & CLOSING_BIT != 0
    }

    /// The receiver is dropped, and everything it gives back has been pushed.
    pub(crate) fn is_closed(self) -> bool {
        self.0 & CLOSED_BIT != 0
    }
}

/// The state word. Each method is one atomic operation; the ordering of each is explained where
/// it is written.
pub(crate) struct AtomicSendState(AtomicU8);

impl AtomicSendState {
    pub(crate) fn new() -> Self {
        Self(AtomicU8::new(SendState::EMPTY.0))
    }

    /// The sender's reading, and `is_closed` for anyone.
    ///
    /// `Acquire`: a reading that shows a take or a drop finished also shows what the receiver did
    /// before it said so, its pop of the cell and its pushes of what goes back.
    pub(crate) fn load(&self) -> SendState {
        SendState(self.0.load(Ordering::Acquire))
    }

    /// The sender's one change: from `current` to `new`, or the state it found instead.
    ///
    /// `Release` on success: the push into the cell `new` names is visible to the receiver that
    /// takes it. `Acquire` on failure, as [`Self::load`], because the sender goes on from that
    /// reading.
    pub(crate) fn compare_exchange(
        &self,
        current: SendState,
        new: SendState,
    ) -> Result<(), SendState> {
        match self
            .0
            .compare_exchange(current.0, new.0, Ordering::Release, Ordering::Acquire)
        {
            Ok(_) => Ok(()),
            Err(found) => Err(SendState(found)),
        }
    }

    /// The receiver takes the value that waits, if one does, and returns its cell. It is one read
    /// and at most one atomic operation that changes the word, whatever the sender does
    /// meanwhile. [`Self::finish_take`] ends the take.
    pub(crate) fn claim(&self) -> Option<ValueCell> {
        // `Relaxed`: this only decides whether to claim. A send that happened before this call
        // is seen by any load, and the change below is what synchronizes with the push.
        SendState(self.0.load(Ordering::Relaxed)).sent_cell()?;
        // `Acquire`: the push into the cell is visible to the pop. Nothing is published by it:
        // the sender only has to stop using that cell, which the value itself tells it.
        // A value withdrawn since the load above leaves both fields empty.
        SendState(self.0.fetch_add(FIELDS_SWAPPED_BIT, Ordering::Acquire)).sent_cell()
    }

    /// Ends a take: the cell is empty again.
    pub(crate) fn finish_take(&self) {
        // `Relaxed`: only the receiver, which is calling, changes which field is which.
        let shift = SendState(self.0.load(Ordering::Relaxed)).taking_shift();
        // `Release`: a sender that sees the cell free also sees the pop finished and the old
        // value pushed back.
        self.0
            .fetch_and(!(CELL_FIELD_MASK << shift), Ordering::Release);
    }

    /// Begins the receiver's drop: the sender can send, replace and withdraw nothing from now on.
    /// Returns the cell of a value that still waited, which is now the receiver's.
    pub(crate) fn begin_close(&self) -> Option<ValueCell> {
        // `Acquire`: the push into that cell is visible to the pop.
        SendState(self.0.fetch_or(CLOSING_BIT, Ordering::Acquire)).sent_cell()
    }

    /// Ends the receiver's drop, after its last push.
    pub(crate) fn finish_close(&self) {
        // `Release`: whoever sees the receiver dropped finds everything it gave back.
        self.0.fetch_or(CLOSED_BIT, Ordering::Release);
    }
}
