//! The tick under loom: no thread of its own. The model steps the body by hand
//! through its `Ticker`, which also runs the last pass.

use crate::Shared;

/// The model's ticker runs the passes: nothing to do here.
pub(super) fn inline_pass(_shared: &Shared) {}

/// The model's ticker runs the last pass: nothing to do here.
pub(super) fn drop_pass(_shared: &Shared) {}
