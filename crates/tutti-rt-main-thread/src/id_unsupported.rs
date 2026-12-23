//! Neither Unix nor Windows: no thread identity is read.

/// A web target without the `atomics` feature has one thread, so one identity
/// names it; anywhere else threads cannot be told apart.
pub(super) const KNOWN: bool = cfg!(all(target_family = "wasm", not(target_feature = "atomics")));

pub(super) fn raw() -> usize {
    0
}
