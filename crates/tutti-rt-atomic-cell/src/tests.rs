use super::*;
use crate::AtomicWord;

#[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
#[repr(u8)]
enum Mode {
    Off,
    Preroll,
    Always = 7,
}

#[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
enum Rate {
    Slow = 1,
    Fast = 4,
}

/// With explicit non-contiguous discriminants the word is still the discriminant, and
/// every other word, small or `u64::MAX`, decodes to nothing.
#[test]
fn explicit_discriminants_are_the_words_and_every_other_word_is_refused() {
    for (rate, word) in [(Rate::Slow, 1), (Rate::Fast, 4)] {
        assert_eq!(rate.to_word(), word);
        assert_eq!(Rate::from_word(word), Some(rate));
    }
    for word in (0..16).chain([u64::MAX]).filter(|w| *w != 1 && *w != 4) {
        assert_eq!(Rate::from_word(word), None, "word {word}");
    }
}

/// A word is the variant's discriminant, and every variant decodes back.
#[test]
fn every_variant_round_trips_through_its_discriminant() {
    for (mode, word) in [(Mode::Off, 0), (Mode::Preroll, 1), (Mode::Always, 7)] {
        assert_eq!(mode.to_word(), word);
        assert_eq!(Mode::from_word(word), Some(mode));
    }
}

/// A word that is no variant's discriminant is refused: the gap between
/// explicit discriminants and the words past the last.
#[test]
fn a_word_no_variant_encodes_is_refused() {
    for word in [2, 6, 8, 255, 256, u64::MAX] {
        assert_eq!(Mode::from_word(word), None, "word {word}");
    }
}

/// A cell returns the last value set, for each variant in turn.
#[test]
fn a_get_returns_the_last_set() {
    let cell = AtomicCell::new(Mode::Preroll);
    assert_eq!(cell.load(), Mode::Preroll);
    for mode in [Mode::Always, Mode::Off, Mode::Always] {
        cell.store(mode);
        assert_eq!(cell.load(), mode);
    }
}

/// A `AtomicWord` whose decode refuses its own encoding is caught at the
/// write that would have stored the word.
#[test]
#[should_panic(expected = "refuses the word")]
fn a_broken_encoding_is_refused_at_the_write() {
    #[derive(Clone, Copy)]
    struct Broken;
    impl AtomicWord for Broken {
        fn to_word(self) -> u64 {
            1
        }
        fn from_word(_: u64) -> Option<Self> {
            None
        }
    }
    let _ = AtomicCell::new(Broken);
}

/// `swap` returns the value it replaced and leaves the new one.
#[test]
fn swap_returns_the_replaced_value() {
    let cell = AtomicCell::new([0u32, 0]);
    cell.store([7, 8]);
    assert_eq!(cell.swap([0, 0]), [7, 8]);
    assert_eq!(cell.load(), [0, 0]);
    assert_eq!(cell.swap([1, 2]), [0, 0]);
    assert_eq!(cell.load(), [1, 2]);
}

/// A pair keeps both halves apart, at the extremes of each.
#[test]
fn a_pair_of_words_round_trips_both_halves() {
    for pair in [[0, 0], [u32::MAX, 0], [0, u32::MAX], [1, u32::MAX - 1]] {
        let cell = AtomicCell::new(pair);
        assert_eq!(cell.load(), pair);
    }
    assert_eq!([1u32, 2].to_word(), 1 | 2 << 32);
}

/// The unit is word `0`, and any other word decodes to nothing.
#[test]
fn the_unit_is_word_zero() {
    assert_eq!(().to_word(), 0);
    assert_eq!(<()>::from_word(0), Some(()));
    assert_eq!(<()>::from_word(1), None);
    AtomicCell::new(()).store(());
}
