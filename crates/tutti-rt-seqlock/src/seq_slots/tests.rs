use super::*;

fn drained(reader: &mut SeqSlotsReader<f64>) -> Vec<(usize, f64)> {
    let mut out = Vec::new();
    reader.drain(|slot, value, _| out.push((slot, value)));
    out
}

/// **Many writes to one slot before a drain are one value, the last**, given up
/// once.
#[test]
fn writes_before_a_drain_coalesce_to_the_last() {
    let (mut writer, mut reader) = seq_slots::<f64>(2);
    for step in 0..100 {
        writer.write(1, f64::from(step));
    }
    assert_eq!(drained(&mut reader), [(1, 99.0)]);
    assert!(drained(&mut reader).is_empty());
}

/// **A new epoch makes the writes before it stale; a write after it is not.**
#[test]
fn a_new_epoch_voids_the_writes_before_it() {
    let (mut writer, mut reader) = seq_slots::<f64>(2);
    writer.write(0, 1.0);
    writer.new_epoch();
    assert!(drained(&mut reader).is_empty());
    writer.write(1, 2.0);
    assert_eq!(drained(&mut reader), [(1, 2.0)]);
    assert!(
        drained(&mut reader).is_empty(),
        "the stale cell is not given up later"
    );
    writer.write(0, 3.0);
    assert_eq!(drained(&mut reader), [(0, 3.0)]);
}

/// **A new epoch between the reads and the epoch load drops what was read.**
#[test]
fn a_new_epoch_inside_a_drain_voids_what_it_had_read() {
    let (mut writer, mut reader) = seq_slots::<f64>(2);
    writer.write(0, 1.0);
    writer.write(1, 2.0);
    reader.collect();
    writer.new_epoch();
    let mut applied = Vec::new();
    reader.finish(0, |slot, value, _| applied.push((slot, value)));
    assert!(applied.is_empty(), "{applied:?}");
}

/// **Epochs compare as serial numbers across the 32-bit wrap.**
#[test]
fn epochs_compare_across_the_wrap() {
    assert!(Epoch(u32::MAX).is_before(Epoch(0)));
    assert!(Epoch(u32::MAX - 5).is_before(Epoch(3)));
    assert!(!Epoch(0).is_before(Epoch(u32::MAX)));
    assert!(!Epoch(3).is_before(Epoch(u32::MAX - 5)));
    assert!(!Epoch(7).is_before(Epoch(7)));
    assert!(Epoch(6).is_before(Epoch(7)));
    assert!(!Epoch(7).is_before(Epoch(6)));
}

/// **A drain over slots no write has touched skips the sweep.** Only the
/// generation keeps it off once the slot is marked and its own record forgotten.
#[test]
fn an_unchanged_generation_skips_the_sweep() {
    let (mut writer, mut reader) = seq_slots::<f64>(1);
    assert!(drained(&mut reader).is_empty());
    writer.write(0, 1.0);
    assert_eq!(drained(&mut reader), [(0, 1.0)]);
    reader.seen[0] = 0;
    reader.pending[0] = 1;
    assert!(drained(&mut reader).is_empty(), "the sweep was skipped");
    writer.write(0, 2.0);
    assert_eq!(drained(&mut reader), [(0, 2.0)]);
}

/// **Every slot is reached**, on both sides of each 64-slot word, in index order
/// and once each, and a later drain yields only what changed after the first.
#[test]
fn slots_across_words_are_each_yielded_once_in_order() {
    let (mut writer, mut reader) = seq_slots::<f64>(130);
    let slots = [129, 0, 64, 63, 127, 128, 1];
    for slot in slots {
        writer.write(slot, slot as f64);
    }
    let mut ordered = slots.map(|slot| (slot, slot as f64));
    ordered.sort_by_key(|&(slot, _)| slot);
    assert_eq!(drained(&mut reader), ordered);
    writer.write(64, 0.5);
    assert_eq!(drained(&mut reader), [(64, 0.5)]);
    for slot in 0..130 {
        writer.write(slot, 2.0);
    }
    assert_eq!(drained(&mut reader).len(), 130);
}

/// **A slot read before its bit is taken is not yielded twice**: the write a
/// drain already copied leaves its bit for the next one.
#[test]
fn a_write_already_copied_is_not_yielded_again_for_its_bit() {
    let (mut writer, mut reader) = seq_slots::<f64>(2);
    writer.write(0, 1.0);
    assert_eq!(drained(&mut reader), [(0, 1.0)]);
    writer.changed[0].fetch_or(1, Ordering::Release);
    writer.write(1, 2.0);
    assert_eq!(drained(&mut reader), [(1, 2.0)]);
}

/// **A value of any size round-trips whole**, with its epoch beside it.
#[test]
fn a_wide_value_round_trips() {
    let (mut writer, mut reader) = seq_slots::<[u32; 3]>(1);
    writer.write(0, [1, 2, 3]);
    let mut got = Vec::new();
    reader.drain(|slot, value, _| got.push((slot, value)));
    assert_eq!(got, [(0, [1, 2, 3])]);
}

/// **The epoch reader sees a new epoch without the reader**: a thread that does
/// not own the slot reader learns of a reset from the word the writer bumps.
#[test]
fn an_epoch_reader_sees_a_new_epoch_without_the_reader() {
    let (mut writer, reader) = seq_slots::<f64>(1);
    let epoch = reader.epoch_reader();
    assert_eq!(epoch.get(), reader.epoch());
    assert_eq!(epoch.get().get(), 0);
    writer.new_epoch();
    assert_eq!(epoch.get().get(), 1);
    assert_eq!(reader.epoch().get(), 1);
}

/// **A drain says which epoch it checked its values against**, so a value kept
/// past it is known stale once the epoch moves on.
#[test]
fn a_drain_yields_the_epoch_it_checked() {
    let (mut writer, mut reader) = seq_slots::<f64>(1);
    writer.write(0, 1.0);
    let mut seen = Vec::new();
    reader.drain(|slot, value, epoch| seen.push((slot, value, epoch.get())));
    assert_eq!(seen, [(0, 1.0, 0)]);
    writer.new_epoch();
    writer.write(0, 2.0);
    seen.clear();
    reader.drain(|slot, value, epoch| seen.push((slot, value, epoch.get())));
    assert_eq!(seen, [(0, 2.0, 1)]);
}

/// **A drain no write overlaps brings `swept` up to `written`**, and a drain
/// with nothing written leaves it there; a new epoch voids the write and still
/// counts it as swept.
#[test]
fn a_quiet_drain_sweeps_up_to_what_was_written() {
    let (mut writer, mut reader) = seq_slots::<f64>(2);
    assert_eq!(writer.written(), reader.swept(), "nothing written");
    writer.write(0, 1.0);
    writer.write(1, 2.0);
    assert_eq!(writer.written(), Generation::new(2));
    assert!(!reader.swept().has_reached(writer.written()));
    assert_eq!(drained(&mut reader).len(), 2);
    assert_eq!(reader.swept(), writer.written());
    assert!(drained(&mut reader).is_empty());
    assert_eq!(reader.swept(), writer.written());

    writer.write(0, 3.0);
    writer.new_epoch();
    assert!(drained(&mut reader).is_empty(), "stale by the epoch");
    assert!(reader.swept().has_reached(writer.written()));
}

/// **Generations compare as serial numbers across the wrap.**
#[test]
fn a_generation_has_reached_an_earlier_one_across_the_wrap() {
    let (late, early) = (Generation::new(3), Generation::new(u32::MAX - 2));
    assert!(late.has_reached(early) && !early.has_reached(late));
    assert!(late.has_reached(late));
}

/// **A generation and an epoch are a 32-bit serial**: each is four bytes, so a
/// gauge stores it in one native atomic word, and every `u32` round-trips
/// through one.
#[test]
fn a_generation_and_an_epoch_are_u32_serials() {
    assert_eq!(size_of::<Generation>(), 4);
    assert_eq!(size_of::<Epoch>(), 4);
    for raw in [0, 1, u32::MAX] {
        let (mut generation, read) = tutti_rt_metrics::gauge(Generation::new(0));
        generation.set(Generation::new(raw));
        assert_eq!(read.get(), Generation::new(raw));
        let (mut epoch, read) = tutti_rt_metrics::gauge(Epoch(0));
        epoch.set(Epoch(raw));
        assert_eq!(read.get(), Epoch(raw));
    }
}

/// **A generation gauge shows the latest generation set, across the 32-bit
/// wrap.**
#[test]
fn a_generation_gauge_reads_the_latest_set() {
    let (mut writer, published) = tutti_rt_metrics::gauge(Generation::new(0));
    assert_eq!(published.get(), Generation::new(0));
    writer.set(Generation::new(u32::MAX - 1));
    assert_eq!(published.get(), Generation::new(u32::MAX - 1));
    writer.set(Generation::new(1));
    assert_eq!(published.get(), Generation::new(1));
    assert!(published.get().has_reached(Generation::new(u32::MAX - 1)));
}

/// **The next generation is one serial on, wrapping to zero**, and has reached
/// the one it follows.
#[test]
fn the_next_generation_wraps() {
    for (raw, after) in [(0, 1), (41, 42), (u32::MAX - 1, u32::MAX), (u32::MAX, 0)] {
        let next = Generation::new(raw).next();
        assert_eq!(next, Generation::new(after));
        assert!(next.has_reached(Generation::new(raw)));
        assert!(!Generation::new(raw).has_reached(next));
    }
}

/// Drains with an `apply` that panics on `slot`, and takes the panic.
fn drain_panicking_at(reader: &mut SeqSlotsReader<f64>, slot: usize) {
    let call = std::panic::AssertUnwindSafe(|| {
        reader.drain(|at, _, _| assert_ne!(at, slot, "apply"));
    });
    assert!(std::panic::catch_unwind(call).is_err(), "the panic goes on");
}

/// **A panic in `apply` loses only the value it panicked on**: the slots not yet passed on come
/// at the next drain, and until then the drains have not got as far as their writes.
#[test]
fn slots_left_by_a_panic_come_at_the_next_drain() {
    let (mut writer, mut reader) = seq_slots::<f64>(70);
    for slot in [0, 1, 65] {
        writer.write(slot, slot as f64);
    }
    drain_panicking_at(&mut reader, 0);
    assert!(!reader.swept().has_reached(writer.written()));
    assert_eq!(drained(&mut reader), [(1, 1.0), (65, 65.0)]);
    assert!(reader.swept().has_reached(writer.written()));
    assert!(drained(&mut reader).is_empty());
}

/// **A panic on the last slot leaves nothing to come again.**
#[test]
fn a_panic_on_the_last_slot_leaves_nothing() {
    let (mut writer, mut reader) = seq_slots::<f64>(2);
    writer.write(0, 1.0);
    writer.write(1, 2.0);
    drain_panicking_at(&mut reader, 1);
    assert!(reader.swept().has_reached(writer.written()));
    assert!(drained(&mut reader).is_empty());
}
