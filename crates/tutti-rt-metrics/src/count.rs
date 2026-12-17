//! [`Count`], the value a counter holds as one or more `u64` totals.

/// The array type `[u64; N]` (with `N >= 1`) that holds a [`Count`]'s totals.
///
/// You cannot implement this trait; it exists so that `Count::Words` can be
/// named.
pub trait Words: words::Sealed + Copy {
    /// The number of totals: `N`, a compile error when `N` is 0.
    const LEN: usize;
    /// All totals zero.
    fn zeroed() -> Self;
    /// The totals as a slice of `LEN` words.
    fn as_slice(&self) -> &[u64];
    /// The totals as a mutable slice of `LEN` words.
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

/// A count made of one or more `u64` totals, so that an atomic counter can
/// store it.
///
/// [`to_words`](Self::to_words) splits the value into its totals and
/// [`from_words`](Self::from_words) rebuilds it, so
/// `from_words(u.to_words()) == u`. A counter keeps one atomic per total and
/// adds each total separately, saturating it at `u64::MAX`, so a carry never
/// crosses from one total to the next. A [`Counter`](crate::Counter)
/// and a [`SharedCounter`](crate::SharedCounter) hold a `Count`.
///
/// Each total only grows. A reader that runs at the same time as an add may see
/// the first total from before the add and the second from after it. If your
/// totals must agree at one instant, do not use `Count`.
///
/// Implement it for a newtype to get a typed counter (`Counter<Dropped>`)
/// rather than a bare number. It is implemented for `u64`.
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
pub trait Count: Copy + Send + 'static {
    /// The totals: `[u64; N]`, one word per total.
    type Words: Words;
    /// Returns the value as its totals.
    fn to_words(self) -> Self::Words;
    /// Returns the value whose totals `to_words` returned.
    fn from_words(words: Self::Words) -> Self;
}

/// A bare `u64` is a count of one total.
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
