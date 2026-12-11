//! The derive's expansion, built in the crate that re-exports it.

use std::num::NonZeroU64;

use crate::{Id, Mint};

/// A test id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Id)]
struct WidgetId(NonZeroU64);

/// A test id a caller names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Id)]
#[id(named)]
struct NamedId(NonZeroU64);

#[test]
fn a_derived_named_id_is_built_from_a_number_and_a_zero_is_refused() {
    assert_eq!(NamedId::of(3).get(), 3);
    assert_eq!(NamedId::new(0), None);
    assert_eq!(NamedId::mint(&Mint::new()), NamedId::of(1));
}

#[test]
fn a_derived_id_of_a_fresh_mint_starts_at_one_and_counts_up() {
    let mint = Mint::new();
    let ids: Vec<u64> = (0..3).map(|_| WidgetId::mint(&mint).get()).collect();
    assert_eq!(ids, [1, 2, 3]);
}

#[test]
fn a_derived_id_refuses_zero() {
    assert_eq!(WidgetId::new(0), None);
    assert_eq!(WidgetId::new(7).map(WidgetId::get), Some(7));
}

#[test]
#[should_panic(expected = "an id is not 0")]
fn a_derived_of_refuses_zero() {
    let _ = WidgetId::of(0);
}

#[test]
fn a_derived_display_is_the_bare_number_and_debug_names_the_type() {
    let id = WidgetId::of(12);
    assert_eq!(id.to_string(), "12");
    assert_eq!(format!("{id:>4}"), "  12");
    assert_eq!(format!("{id:?}"), "WidgetId(12)");
}

#[test]
fn derived_ids_order_by_number() {
    let mint = Mint::new();
    let (a, b) = (WidgetId::mint(&mint), WidgetId::mint(&mint));
    assert!(a < b);
    assert_ne!(a, b);
    assert_eq!(a, WidgetId::of(1));
}

#[test]
fn a_derived_id_is_one_word_and_an_option_of_it_is_too() {
    assert_eq!(size_of::<WidgetId>(), 8);
    assert_eq!(size_of::<Option<WidgetId>>(), 8);
}
