use ptyd::usage::codex::{Counters, Meter};

fn counters(input: u64, cached: u64, output: u64, reasoning: u64) -> Counters {
    Counters {
        input,
        cached,
        output,
        reasoning,
    }
}

#[test]
fn tracks_codex_usage_across_resets_serialization_and_streams() {
    let mut meter = Meter::default();
    assert_eq!(
        meter.observe(1_000, counters(12, 5, 7, 2), false),
        Some(counters(12, 5, 7, 2))
    );
    assert_eq!(meter.observe(1_000, counters(12, 5, 7, 2), false), None);
    assert_eq!(meter.observe(999, counters(99, 99, 99, 99), false), None);
    assert_eq!(
        meter.observe(2_000, counters(20, 8, 12, 4), false),
        Some(counters(8, 3, 5, 2))
    );

    let reset_delta = meter.observe(3_000, counters(3, 1, 2, 1), true);
    assert!(reset_delta.is_none() || reset_delta == Some(counters(3, 1, 2, 1)));
    assert_eq!(
        meter.observe(4_000, counters(7, 2, 5, 1), false),
        Some(counters(4, 1, 3, 0))
    );

    let sample = counters(1, 2, 3, 4);
    let raw = serde_json::to_string(&sample).unwrap();
    assert_eq!(serde_json::from_str::<Counters>(&raw).unwrap(), sample);

    let encoded = serde_json::to_string(&meter).unwrap();
    let mut restored: Meter = serde_json::from_str(&encoded).unwrap();
    assert_eq!(
        restored.observe(5_000, counters(9, 3, 6, 1), false),
        Some(counters(2, 1, 1, 0))
    );

    let mut other = Meter::default();
    assert_eq!(
        other.observe(1_000, counters(9, 0, 1, 0), false),
        Some(counters(9, 0, 1, 0))
    );
    assert_eq!(
        other.observe(2_000, counters(10, 1, 2, 1), false),
        Some(counters(1, 1, 1, 1))
    );
}
