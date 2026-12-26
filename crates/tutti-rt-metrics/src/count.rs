//! [`Count`], the value of a counter: one or more `u64` totals.

/// The array `[u64; N]` that holds a [`Count`]'s totals, with `N` at least 1.
///
/// You cannot implement it. It exists so that [`Count::Words`] can be named.
pub trait Words: words::Sealed + Copy {
    /// The number of totals, `N`. An `N` of 0 does not compile.
    const LEN: usize;
    /// Returns all totals as zero.
    fn zeroed() -> Self;
    /// Returns the totals as a slice of `LEN` words.
    fn as_slice(&self) -> &[u64];
    /// Returns the totals as a mutable slice of `LEN` words.
    fn as_mut_slice(&mut self) -> &mut [u64];
}

mod words {
    pub trait Sealed {}
    impl<const N: usize> Sealed for [u64; N] {}
}

impl<const N: usize> Words for [u64; N] {
    const LEN: usize = {
        assert!(N >= 1, "a count has at least one total");
        N
    };
    #[inline]
    fn zeroed() -> Self {
        [0; N]
    }
    #[inline]
    fn as_slice(&self) -> &[u64] {
        self
    }
    #[inline]
    fn as_mut_slice(&mut self) -> &mut [u64] {
        self
    }
}

/// A value a counter can keep: one or more `u64` totals.
///
/// Implement it for a newtype to get a typed counter, such as `Counter<Dropped>`, rather than a
/// bare number. It is implemented for `u64`.
///
/// [`to_words`](Self::to_words) splits a value into its totals and
/// [`from_words`](Self::from_words) rebuilds it, so `from_words(u.to_words()) == u`.
///
/// # Examples
///
/// ```
/// use tutti_rt_metrics::Count;
///
/// #[derive(Clone, Copy, Debug, PartialEq)]
/// struct Dropped(u64);
///
/// impl Count for Dropped {
///     type Words = [u64; 1];
///     fn to_words(self) -> [u64; 1] {
///         [self.0]
///     }
///     fn from_words([total]: [u64; 1]) -> Self {
///         Dropped(total)
///     }
/// }
///
/// assert_eq!(Dropped::from_words(Dropped(7).to_words()), Dropped(7));
/// ```
///
/// # Several totals
///
/// Each total is added to on its own and stops at `u64::MAX`, so nothing carries from one to the
/// next. Each only grows. A reader that overlaps an add may see the first total from before it and
/// the second from after it. If your totals must agree at one instant, do not use `Count`.
pub trait Count: Copy + Send + 'static {
    /// The totals: `[u64; N]`, one word each.
    type Words: Words;
    /// Returns the value as its totals.
    fn to_words(self) -> Self::Words;
    /// Returns the value that has these totals.
    fn from_words(words: Self::Words) -> Self;
}

/// A bare `u64` is one total.
impl Count for u64 {
    type Words = [u64; 1];
    #[inline]
    fn to_words(self) -> [u64; 1] {
        [self]
    }
    #[inline]
    fn from_words([count]: [u64; 1]) -> Self {
        count
    }
}
