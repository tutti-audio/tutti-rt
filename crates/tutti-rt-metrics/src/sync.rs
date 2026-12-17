//! The primitives the cells are written against: `loom`'s under `--cfg loom`,
//! `std`'s otherwise, so a model checks the code that ships.

#[cfg(loom)]
pub(crate) use loom::sync::Arc;
#[cfg(loom)]
pub(crate) use loom::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(not(loom))]
pub(crate) use alloc::sync::Arc;
#[cfg(not(loom))]
pub(crate) use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The cell a gauge's value is stored in: `atomic::Atomic<U>`.
#[cfg(not(loom))]
pub(crate) use atomic::Atomic as Value;

/// The gauge's value under loom, which does not model `atomic::Atomic`: the
/// value's bytes travel in a loom `AtomicU64`, so loom explores every
/// interleaving and ordering of the word, and the `U` it stands for is found in
/// a table of the values stored so far (a std mutex, which loom does not see).
/// A value is added to the table before the word that names it is stored.
#[cfg(loom)]
pub(crate) struct Value<U> {
    word: AtomicU64,
    stored: std::sync::Mutex<std::vec::Vec<(u64, U)>>,
}

#[cfg(loom)]
impl<U: bytemuck::NoUninit> Value<U> {
    pub(crate) fn new(value: U) -> Self {
        let word = Self::word_of(&value);
        Self {
            word: AtomicU64::new(word),
            stored: std::sync::Mutex::new(std::vec![(word, value)]),
        }
    }

    /// The bytes of `value`, zero-extended to a word. `U` is at most 8 bytes:
    /// the gauge refuses a larger one when it is built.
    fn word_of(value: &U) -> u64 {
        let bytes = bytemuck::bytes_of(value);
        let mut word = [0; 8];
        word[..bytes.len()].copy_from_slice(bytes);
        u64::from_ne_bytes(word)
    }

    pub(crate) fn store(&self, value: U, order: Ordering) {
        let word = Self::word_of(&value);
        {
            let mut stored = self.stored.lock().unwrap();
            if !stored.iter().any(|(known, _)| *known == word) {
                stored.push((word, value));
            }
        }
        self.word.store(word, order);
    }

    pub(crate) fn load(&self, order: Ordering) -> U {
        let word = self.word.load(order);
        let stored = self.stored.lock().unwrap();
        stored
            .iter()
            .find_map(|(known, value)| (*known == word).then_some(*value))
            .expect("a stored word's value is in the table")
    }
}
