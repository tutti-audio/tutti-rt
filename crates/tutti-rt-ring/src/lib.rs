//! [`ring()`]: a bounded single-producer single-consumer queue of any `Send`
//! value for an audio thread.
//!
//! A push or a pop is wait-free: a few plain loads and one `Release` store.
//! Neither end allocates, locks or frees after the ring is made, except that a
//! popped or dropped value is freed where that happens. What a push into a
//! full ring does is chosen at construction ([`Overflow`]); a refused value
//! comes back to the caller ([`Returned`]), and the ring counts what it lost
//! ([`LossCount`]). A `loom` model checks the shipped code.

mod ring;
mod sync;

pub use ring::{
    Drain, Iter, LossCount, Overflow, PushError, Returned, RingReader, RingWriter, ring,
};
