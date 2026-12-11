//! The claim word: one atomic that grants either any number of shared claims
//! or one exclusive claim, never both.
//!
//! Every element of a [`ClaimTable`](crate::ClaimTable) has one. The `loom`
//! models in `tests/split_loom.rs` run this code.
//!
//! # The word
//!
//! A `u32`: [`EXCLUSIVE`] (the top bit) while an exclusive claim is held,
//! otherwise the number of shared claims. A claim is granted by one
//! atomic read-modify-write with `Acquire`, a release is `Release`, so whatever a
//! holder wrote is visible to the next claimer of the word.
//!
//! # Claims
//!
//! Every claim is a compare-exchange, so a refused claim writes nothing: the
//! word only ever counts claims that were granted, and a claim is refused only
//! while a conflicting one is held. A shared claim retries when another shared
//! claim or release changed the count between its load and its exchange; each
//! retry follows another thread's progress, so the claim is lock-free. It
//! never retries against an exclusive claim, which it refuses.

// The word's atomic: `std`'s in a real build, `loom`'s under `--cfg loom`, so
// the models check this code rather than a replica.
use crate::sync::{AtomicU32, Ordering};

/// The exclusive bit. Below it: the number of shared claims.
const EXCLUSIVE: u32 = 1 << 31;

/// One shared-or-exclusive claim state. See the module docs.
#[derive(Debug)]
pub(crate) struct ClaimWord(AtomicU32);

impl ClaimWord {
    /// A word with no claim on it.
    #[cfg(not(loom))]
    pub(crate) const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// A word with no claim on it (`loom`'s atomics are not `const`).
    #[cfg(loom)]
    pub(crate) fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Releases every claim. `&mut` proves none is live; a claim whose holder
    /// was leaked is discarded.
    #[inline]
    pub(crate) fn clear(&mut self) {
        self.0.store(0, Ordering::Relaxed);
    }

    /// Adds a shared claim unless an exclusive one is held, or the count would
    /// reach the exclusive bit; `false` then, with nothing written.
    #[inline]
    pub(crate) fn claim_shared(&self) -> bool {
        let mut word = self.0.load(Ordering::Relaxed);
        loop {
            if word & EXCLUSIVE != 0 || word + 1 >= EXCLUSIVE {
                return false;
            }
            match self
                .0
                .compare_exchange(word, word + 1, Ordering::Acquire, Ordering::Relaxed)
            {
                Ok(_) => return true,
                Err(now) => word = now,
            }
        }
    }

    /// Takes the word if nothing holds it; `false` if anything does.
    #[inline]
    pub(crate) fn claim_exclusive(&self) -> bool {
        self.0
            .compare_exchange(0, EXCLUSIVE, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    /// Turns the caller's shared claim into an exclusive one if it is the only
    /// shared claim; `false` if another is held, with the caller's claim kept.
    #[inline]
    pub(crate) fn upgrade(&self) -> bool {
        self.0
            .compare_exchange(1, EXCLUSIVE, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    /// Drops one shared claim.
    #[inline]
    pub(crate) fn release_shared(&self) {
        self.0.fetch_sub(1, Ordering::Release);
    }

    /// Drops the exclusive claim. Nothing else writes the word while it is
    /// held, so the word goes back to no claim.
    #[inline]
    pub(crate) fn release_exclusive(&self) {
        self.0.store(0, Ordering::Release);
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    /// A word holding `count` shared claims.
    fn shared(count: u32) -> ClaimWord {
        let word = ClaimWord::new();
        word.0.store(count, Ordering::Relaxed);
        word
    }

    #[test]
    fn a_shared_claim_is_refused_at_the_cap_and_writes_nothing() {
        let word = shared(EXCLUSIVE - 2);
        assert!(
            word.claim_shared(),
            "the last count below the exclusive bit"
        );
        assert_eq!(word.0.load(Ordering::Relaxed), EXCLUSIVE - 1);
        assert!(
            !word.claim_shared(),
            "the count would reach the exclusive bit"
        );
        assert_eq!(
            word.0.load(Ordering::Relaxed),
            EXCLUSIVE - 1,
            "a refusal writes nothing"
        );
    }

    #[test]
    fn releasing_one_shared_claim_at_the_cap_lets_one_more_in() {
        let word = shared(EXCLUSIVE - 1);
        assert!(!word.claim_shared());
        word.release_shared();
        assert!(word.claim_shared());
        assert!(!word.claim_shared());
        assert_eq!(word.0.load(Ordering::Relaxed), EXCLUSIVE - 1);
    }

    #[test]
    fn an_exclusive_claim_is_refused_while_any_shared_claim_is_held() {
        let word = ClaimWord::new();
        assert!(word.claim_shared());
        assert!(!word.claim_exclusive());
        assert_eq!(
            word.0.load(Ordering::Relaxed),
            1,
            "a refusal writes nothing"
        );
        word.release_shared();
        assert!(word.claim_exclusive());
        assert!(
            !word.claim_shared(),
            "no shared claim beside an exclusive one"
        );
        assert_eq!(word.0.load(Ordering::Relaxed), EXCLUSIVE);
    }

    #[test]
    fn an_exclusive_claim_is_refused_at_the_shared_cap() {
        let word = shared(EXCLUSIVE - 1);
        assert!(!word.claim_exclusive());
        assert_eq!(word.0.load(Ordering::Relaxed), EXCLUSIVE - 1);
    }
}
