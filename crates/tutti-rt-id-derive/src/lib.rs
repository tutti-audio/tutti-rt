//! A derive macro for typed ids minted from a `tutti_rt_id::Mint`.
//!
//! Depend on `tutti-rt-id` and use `tutti_rt_id::Id`, which re-exports the derive. This crate
//! cannot be used on its own: the code it writes names `::tutti_rt_id` and `::core` only.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;

mod id;

/// Derives the methods and `Display` of an id type: a tuple struct with one `NonZeroU64`
/// field and no generics.
///
/// The derive writes `mint(&Mint)`, `new(raw) -> Option` (`None` for 0), the const `of(raw)`
/// (panics "an id is not 0" for a literal 0) and `get(self) -> u64`, plus a `Display` that
/// writes the bare number. Derive `Clone`, `Copy`, `Debug`, `PartialEq`, `Eq`, `Hash` and
/// whatever else you need yourself; the macro does not. The number is an identity, not a
/// quantity: the first id of a fresh `tutti_rt_id::Mint` is 1.
///
/// By default `mint`, `new` and `of` are `pub(crate)`: only your crate can create an id, so
/// every id in circulation was minted. Add `#[id(named)]` to give them the struct's own
/// visibility, for ids whose numbers the caller chooses (for example a user-assigned meter
/// number). `get` always has the struct's visibility. No `serde` or `TryFrom` implementation
/// is written: to deserialize an id, call `new` and reject `None`.
///
/// # Examples
///
/// ```
/// use std::num::NonZeroU64;
/// use tutti_rt_id::{Id, Mint};
///
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, Id)]
/// pub struct TakeId(NonZeroU64);
///
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, Id)]
/// #[id(named)]
/// pub struct MeterId(NonZeroU64);
///
/// let mint = Mint::new();
/// assert_eq!(TakeId::mint(&mint).get(), 1);
/// assert_eq!(TakeId::mint(&mint).to_string(), "2");
/// assert_eq!(MeterId::new(0), None);
/// assert_eq!(MeterId::of(7).get(), 7);
/// ```
///
/// An enum, a union, a named-field or multi-field struct, a generic type, a field that is not
/// `NonZeroU64` and an `#[id(..)]` argument other than `named` are compile errors that name the
/// type and the reason. The code it writes names `::tutti_rt_id` and `::core`.
#[proc_macro_derive(Id, attributes(id))]
pub fn derive_id(input: TokenStream) -> TokenStream {
    id::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[cfg(test)]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
