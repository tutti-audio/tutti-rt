//! A list of notifiers, notified together.

#![cfg(not(loom))]

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Waker};

use tutti_rt_notify::{Listener, NotifierList, Notifiers};

/// Returns whether `listener` has been notified since it was last asked.
fn is_notified(listener: &mut Listener) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    pin!(listener.notified()).poll(&mut cx).is_ready()
}

#[test]
fn notify_reaches_every_notifier_added_through_any_clone() {
    let (notifiers, _tick) = Notifiers::new();
    let (first, mut first_listener) = notifiers.notifier();
    let (second, mut second_listener) = notifiers.notifier();
    let list = NotifierList::new();
    let clone = list.clone();
    list.add(first);
    clone.add(second);
    assert!(!is_notified(&mut first_listener) && !is_notified(&mut second_listener));
    clone.notify();
    assert!(is_notified(&mut first_listener) && is_notified(&mut second_listener));
    assert!(!is_notified(&mut first_listener));
    list.notify();
    assert!(is_notified(&mut first_listener) && is_notified(&mut second_listener));
}

/// A copy of the list shows what it holds, and notifies the same listeners.
#[test]
fn a_copy_holds_what_was_added_before_it() {
    let (notifiers, _tick) = Notifiers::new();
    let (first, mut first_listener) = notifiers.notifier();
    let (second, mut second_listener) = notifiers.notifier();
    let list = NotifierList::new();
    list.add(first);
    let copy = list.to_vec();
    list.add(second);
    assert_eq!(copy.len(), 1);
    copy[0].notify();
    assert!(is_notified(&mut first_listener));
    assert!(!is_notified(&mut second_listener));
    // In the order added.
    list.to_vec()[1].notify();
    assert!(!is_notified(&mut first_listener));
    assert!(is_notified(&mut second_listener));
}

/// A closed notifier is dropped by the next call of any of the three, and one closed already is
/// not added. The list's `Debug` output shows what it holds without dropping any.
#[test]
fn a_closed_notifier_is_dropped() {
    let (notifiers, _tick) = Notifiers::new();
    let held = |list: &NotifierList| format!("{list:?}").matches("Notifier {").count();
    let list = NotifierList::new();
    let (open, _open_listener) = notifiers.notifier();
    list.add(open);
    let drops: [fn(&NotifierList, &Notifiers); 3] = [
        |list, _| list.notify(),
        |list, _| drop(list.to_vec()),
        |list, notifiers| {
            let (closed, listener) = notifiers.notifier();
            drop(listener);
            list.add(closed);
        },
    ];
    for drop_closed in drops {
        let (notifier, listener) = notifiers.notifier();
        list.add(notifier);
        assert_eq!(held(&list), 2);
        drop(listener);
        drop_closed(&list, &notifiers);
        assert_eq!(held(&list), 1);
    }
}

#[test]
fn clones_are_one_list_and_two_new_lists_are_not() {
    let list = NotifierList::new();
    assert!(list.ptr_eq(&list.clone()));
    assert!(!list.ptr_eq(&NotifierList::new()));
    assert!(!NotifierList::default().ptr_eq(&NotifierList::default()));
}
