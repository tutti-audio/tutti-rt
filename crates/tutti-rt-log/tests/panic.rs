//! Property 8: a caught panic is a record. The hook is process-global: this binary installs it.

#![cfg(not(loom))]

use tracing::Level;
use tutti_rt_log::Record;
use tutti_rt_metrics::SharedCounter;
use tutti_rt_panic::{PanicCounter, install_hook};

#[test]
fn a_caught_panic_becomes_an_error_record_at_its_location_with_its_message() {
    install_hook();
    let guard = PanicCounter::new(SharedCounter::<u64>::new());
    let line = line!() + 1;
    let payload = guard.run(|| -> () { panic!("a node failed") }).unwrap_err();
    let site = payload.site().expect("the hook is installed");
    let record = Record::from_panic("tests::panic", &site);
    assert_eq!(record.level(), Level::ERROR);
    assert_eq!(
        (record.target(), record.message()),
        ("tests::panic", "panicked")
    );
    assert_eq!(
        (record.location().file(), record.location().line()),
        (file!(), line)
    );
    assert_eq!(record.location().column(), site.column());
    assert_eq!(record.text(), Some("a node failed"));
}
