//! `#[derive(Id)]` for `tutti-rt-id`, which re-exports it.
//!
//! The code it writes names `::tutti_rt_id` and `::core` only.
#![forbid(unsafe_code)]

use proc_macro::TokenStream;

mod id;

/// Writes the constructors and `Display` of an id: a tuple struct of one `NonZeroU64`.
///
/// It is written on a tuple struct of one `NonZeroU64` field, with no generics; the site
/// writes the traits it wants beside it (`Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
/// Hash`; `get` takes `self` by value). The number is an identity, not a quantity: the first
/// id of a fresh `tutti_rt_id::Mint` is 1, and `Display` writes the bare number.
///
/// An id is opaque by default: `mint(&Mint)`, `new(raw) -> Option` (`None` for 0) and the
/// `#[track_caller]` const `of` (panics "an id is not 0") are `pub(crate)`, so only the
/// defining crate makes one and a holder cannot name a thing that was never minted.
/// `#[id(named)]` gives them the struct's visibility, for an id the caller chooses (the key of
/// a map the caller fills). `get` has the struct's visibility. No serde and no `TryFrom` are
/// written: a stored id writes its own `Deserialize` through `new`.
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
