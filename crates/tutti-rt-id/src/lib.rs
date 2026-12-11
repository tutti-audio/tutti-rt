//! [`Mint`], a lock-free counter that hands out unique non-zero numbers, and
//! `#[derive(Id)]`, which writes an id type over one.
//!
//! ```
//! use std::num::NonZeroU64;
//! use tutti_rt_id::{Id, Mint};
//!
//! /// One take.
//! #[derive(Clone, Copy, Debug, PartialEq, Eq, Id)]
//! pub struct TakeId(NonZeroU64);
//!
//! /// A meter a caller names.
//! #[derive(Clone, Copy, Debug, PartialEq, Eq, Id)]
//! #[id(named)]
//! pub struct MeterId(NonZeroU64);
//!
//! let mint = Mint::new();
//! let (a, b) = (TakeId::mint(&mint), TakeId::mint(&mint));
//! assert_eq!((a.get(), b.get()), (1, 2));
//! assert_eq!(a.to_string(), "1");
//!
//! assert_eq!(MeterId::new(0), None);
//! assert_eq!(MeterId::of(2).get(), 2);
//! assert_eq!(MeterId::mint(&mint).get(), 3);
//! ```
//!
//! The derive's constructors are `pub(crate)` unless `#[id(named)]` is written;
//! see [`Id`].

#![forbid(unsafe_code)]

mod mint;

pub use mint::Mint;
pub use tutti_rt_id_derive::Id;

// The derive names `::tutti_rt_id`; this alias resolves it inside the crate,
// for its own tests.
#[cfg(test)]
extern crate self as tutti_rt_id;

#[cfg(test)]
mod derive_tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
