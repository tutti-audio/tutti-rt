use std::sync::Arc;

use tutti_rt_lock::Mutex;

use crate::Notifier;

/// The notifiers of all who want to hear of one thing, notified together.
///
/// Clones are one list: what one adds, another notifies. A notifier that
/// [is closed](Notifier::is_closed) is dropped from the list by the next [`add`](Self::add),
/// [`notify`](Self::notify) or [`to_vec`](Self::to_vec).
///
/// # Examples
///
/// Two tasks that wait for the same change:
///
/// ```
/// use std::future::Future;
/// use std::pin::pin;
/// use std::task::{Context, Poll, Waker};
/// use tutti_rt_notify::{NotifierList, Notifiers};
///
/// let (notifiers, _tick) = Notifiers::new();
/// let (first, mut first_listener) = notifiers.notifier();
/// let (second, mut second_listener) = notifiers.notifier();
///
/// let list = NotifierList::new();
/// list.add(first);
/// list.clone().add(second);
///
/// // Something changed.
/// list.notify();
/// let mut cx = Context::from_waker(Waker::noop());
/// assert_eq!(pin!(first_listener.notified()).poll(&mut cx), Poll::Ready(()));
/// assert_eq!(pin!(second_listener.notified()).poll(&mut cx), Poll::Ready(()));
/// ```
///
/// # On the audio thread
///
/// The list is not for the audio thread: `add`, `notify` and `to_vec` take a lock, and may free a
/// closed notifier. A debug build panics where one of them is called in a `RealtimeScope`.
///
/// The audio thread notifies copies, taken beforehand with [`to_vec`](Self::to_vec):
///
/// ```
/// use tutti_rt_notify::{NotifierList, Notifiers};
/// use tutti_rt_scope::RealtimeScope;
///
/// let (notifiers, _tick) = Notifiers::new();
/// let (notifier, _listener) = notifiers.notifier();
/// let list = NotifierList::new();
/// list.add(notifier);
///
/// // On a control thread: copy the list, and hand the copy to the audio thread.
/// let for_audio_thread = list.to_vec();
///
/// // In the audio callback.
/// {
///     let _scope = RealtimeScope::enter();
///     for notifier in &for_audio_thread {
///         notifier.notify();
///     }
/// }
/// // Back on a control thread, where the copies may be dropped.
/// drop(for_audio_thread);
/// ```
#[derive(Clone, Debug, Default)]
pub struct NotifierList(Arc<Mutex<Vec<Notifier>>>);

impl NotifierList {
    /// Creates an empty list.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::NotifierList;
    ///
    /// assert!(NotifierList::new().to_vec().is_empty());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `notifier`, unless it is closed already.
    ///
    /// A notifier added twice is in the list twice, which its listener cannot tell from once.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::{NotifierList, Notifiers};
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, listener) = notifiers.notifier();
    /// drop(listener); // nobody waits any more
    /// let list = NotifierList::new();
    /// list.add(notifier);
    /// assert!(list.to_vec().is_empty());
    /// ```
    pub fn add(&self, notifier: Notifier) {
        let mut notifiers = self.0.lock();
        notifiers.retain(|notifier| !notifier.is_closed());
        if !notifier.is_closed() {
            notifiers.push(notifier);
        }
    }

    /// [Notifies](Notifier::notify) every notifier in the list.
    ///
    /// See [`NotifierList`] for an example.
    pub fn notify(&self) {
        let mut notifiers = self.0.lock();
        notifiers.retain(|notifier| !notifier.is_closed());
        notifiers.iter().for_each(Notifier::notify);
    }

    /// Returns a copy of each notifier in the list, in the order added.
    ///
    /// What is added later is not in the copy. Use it for a thread that must not take the list's
    /// lock: see [On the audio thread](Self#on-the-audio-thread).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::{NotifierList, Notifiers};
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let list = NotifierList::new();
    /// let (notifier, listener) = notifiers.notifier();
    /// list.add(notifier);
    /// assert_eq!(list.to_vec().len(), 1);
    ///
    /// drop(listener);
    /// assert!(list.to_vec().is_empty());
    /// ```
    #[must_use]
    pub fn to_vec(&self) -> Vec<Notifier> {
        let mut notifiers = self.0.lock();
        notifiers.retain(|notifier| !notifier.is_closed());
        notifiers.clone()
    }

    /// Returns whether `self` and `other` are one list: clones of each other.
    ///
    /// Two lists that hold the same notifiers are still two.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::NotifierList;
    ///
    /// let list = NotifierList::new();
    /// assert!(list.ptr_eq(&list.clone()));
    /// assert!(!list.ptr_eq(&NotifierList::new()));
    /// ```
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
