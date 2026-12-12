use super::*;

fn drained(reader: &mut SeqSlotsReader<f64>) -> Vec<(usize, f64)> {
    let mut out = Vec::new();
    reader.drain_in_epoch(|slot, value, _| out.push((slot, value)));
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
    reader.finish(|slot, value, _| applied.push((slot, value)));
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
/// generation keeps it off once the slot's own record is forgotten.
#[test]
fn an_unchanged_generation_skips_the_sweep() {
    let (mut writer, mut reader) = seq_slots::<f64>(1);
    assert!(drained(&mut reader).is_empty());
    writer.write(0, 1.0);
    assert_eq!(drained(&mut reader), [(0, 1.0)]);
    reader.seen[0] = 0;
    assert!(drained(&mut reader).is_empty(), "the sweep was skipped");
    writer.write(0, 2.0);
    assert_eq!(drained(&mut reader), [(0, 2.0)]);
}

/// **A value of any size round-trips whole**, with its epoch beside it.
#[test]
fn a_wide_value_round_trips() {
    let (mut writer, mut reader) = seq_slots::<[u32; 3]>(1);
    writer.write(0, [1, 2, 3]);
    let mut got = Vec::new();
    reader.drain_in_epoch(|slot, value, _| got.push((slot, value)));
    assert_eq!(got, [(0, [1, 2, 3])]);
}

/// **The epoch watch sees a new epoch without the reader**: a thread that does
/// not hold the reader learns of a reset from the word the writer bumps.
#[test]
fn an_epoch_watch_sees_a_new_epoch_without_the_reader() {
    let (mut writer, reader) = seq_slots::<f64>(1);
    let watch = reader.epoch_watch();
    assert_eq!(watch.get(), reader.epoch());
    assert_eq!(watch.get().get(), 0);
    writer.new_epoch();
    assert_eq!(watch.get().get(), 1);
    assert_eq!(reader.epoch().get(), 1);
}

/// **A drain says which epoch it checked its values against**, so a value kept
/// past it is known stale once the epoch moves on.
#[test]
fn a_drain_in_epoch_yields_the_epoch_it_checked() {
    let (mut writer, mut reader) = seq_slots::<f64>(1);
    writer.write(0, 1.0);
    let mut seen = Vec::new();
    reader.drain_in_epoch(|slot, value, epoch| seen.push((slot, value, epoch.get())));
    assert_eq!(seen, [(0, 1.0, 0)]);
    writer.new_epoch();
    writer.write(0, 2.0);
    seen.clear();
    reader.drain_in_epoch(|slot, value, epoch| seen.push((slot, value, epoch.get())));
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

/// **A generation and an epoch are a 32-bit serial in a word**: every `u32`
/// round-trips and a word above `u32::MAX` is refused.
#[test]
fn a_generation_and_an_epoch_are_u32_words() {
    for raw in [0, 1, u32::MAX] {
        let generation = Generation::new(raw);
        assert_eq!(
            Generation::from_word(generation.to_word()),
            Some(generation)
        );
        assert_eq!(Epoch::from_word(u64::from(raw)), Some(Epoch(raw)));
        assert_eq!(Epoch(raw).to_word(), u64::from(raw));
    }
    let above = u64::from(u32::MAX) + 1;
    assert_eq!(Generation::from_word(above), None);
    assert_eq!(Epoch::from_word(above), None);
    assert_eq!(Generation::from_word(u64::MAX), None);
}

/// **A generation gauge shows the latest generation set, across the 32-bit
/// wrap.**
#[test]
fn a_generation_gauge_reads_the_latest_set() {
    let (mut writer, watch) = tutti_rt_gauge::gauge(Generation::new(0));
    assert_eq!(watch.get(), Generation::new(0));
    writer.set(Generation::new(u32::MAX - 1));
    assert_eq!(watch.get(), Generation::new(u32::MAX - 1));
    writer.set(Generation::new(1));
    assert_eq!(watch.get(), Generation::new(1));
    assert!(watch.get().has_reached(Generation::new(u32::MAX - 1)));
}
