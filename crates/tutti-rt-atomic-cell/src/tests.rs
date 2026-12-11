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

/// An integer is its own word, and a word past its range decodes to `None`.
#[test]
fn an_integer_is_its_own_word_and_a_wider_word_is_refused() {
    assert_eq!(AtomicCell::new(0xA5u8).load(), 0xA5);
    assert_eq!(AtomicCell::new(0xBEEFu16).load(), 0xBEEF);
    assert_eq!(AtomicCell::new(u32::MAX).load(), u32::MAX);
    assert_eq!(AtomicCell::new(u64::MAX - 1).load(), u64::MAX - 1);
    assert_eq!(u8::from_word(256), None);
    assert_eq!(u16::from_word(1 << 16), None);
    assert_eq!(u32::from_word(1 << 32), None);
}

/// A `bool` is `0` or `1`, and any other word decodes to `None`.
#[test]
fn a_bool_is_zero_or_one() {
    let flag = AtomicCell::new(false);
    flag.store(true);
    assert!(flag.load());
    assert_eq!(bool::from_word(2), None);
}

/// Every signed integer round-trips by its two's-complement bits, zero-extended
/// from its width.
#[test]
fn signed_integers_round_trip_by_their_twos_complement_bits() {
    assert_eq!((-1_i8).to_word(), 0xFF);
    assert_eq!((-1_i16).to_word(), 0xFFFF);
    assert_eq!((-1_i32).to_word(), 0xFFFF_FFFF);
    assert_eq!((-1_i64).to_word(), u64::MAX);
    for v in [i8::MIN, -1, 0, 1, i8::MAX] {
        assert_eq!(i8::from_word(v.to_word()), Some(v));
    }
    for v in [i16::MIN, -1, 0, 1, i16::MAX] {
        assert_eq!(i16::from_word(v.to_word()), Some(v));
    }
    for v in [i32::MIN, -1, 0, 1, i32::MAX] {
        assert_eq!(i32::from_word(v.to_word()), Some(v));
    }
    for v in [i64::MIN, -1, 0, 1, i64::MAX] {
        assert_eq!(i64::from_word(v.to_word()), Some(v));
    }
}

/// A narrow signed type refuses a word that is not a zero-extended value of
/// its width, such as a sign-extended negative.
#[test]
fn a_narrow_signed_integer_refuses_a_word_past_its_width() {
    assert_eq!(i8::from_word(0x100), None);
    assert_eq!(i8::from_word(u64::MAX), None);
    assert_eq!(i16::from_word(0x1_0000), None);
    assert_eq!(i16::from_word(i64::from(-1_i16) as u64), None);
    assert_eq!(i32::from_word(0x1_0000_0000), None);
    assert_eq!(i32::from_word(i64::from(-1_i32) as u64), None);
    assert_eq!(i64::from_word(u64::MAX), Some(-1));
}

/// A float round-trips bit for bit, a NaN's payload and a negative zero
/// included; an `f32` refuses a word above `u32::MAX`.
#[test]
fn floats_round_trip_bit_for_bit_and_f32_refuses_a_word_past_32_bits() {
    for v in [
        0.0_f32,
        -0.0,
        1.5,
        f32::INFINITY,
        f32::MIN_POSITIVE / 2.0,
        f32::from_bits(0x7FC0_1234),
    ] {
        assert_eq!(
            f32::from_word(v.to_word()).map(f32::to_bits),
            Some(v.to_bits())
        );
    }
    for v in [
        0.0_f64,
        -0.0,
        48_000.25,
        f64::NEG_INFINITY,
        f64::from_bits(0x7FF8_0000_0000_1234),
    ] {
        assert_eq!(
            f64::from_word(v.to_word()).map(f64::to_bits),
            Some(v.to_bits())
        );
    }
    assert_eq!(f32::from_word(1_u64 << 32), None);
    assert_eq!(f32::from_word(u64::MAX), None);
    assert_eq!(f64::from_word(u64::MAX).map(f64::to_bits), Some(u64::MAX));
}
