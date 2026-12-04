//! Semantics section 16 (decisions A3, A8, A10, A13): core-side resolution of `time.last`.
//! Resolution only: no rows are bucketed here.
use astrolab::{
    clock::{Clock, FixedClock, SystemClock},
    config::Config,
    spec::{Time, from_slice},
    window::resolve,
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

fn conformance() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../spec/conformance/fixtures")
}

fn time_of(last: Value, bucket: &str, tz: &str) -> Time {
    time_with(last, bucket, tz, "monday")
}
fn time_with(last: Value, bucket: &str, tz: &str, week_start: &str) -> Time {
    let doc = json!({
        "spec_version":"1.0","source":{"kind":"events"},
        "time":{"last":last,"bucket":bucket,"timezone":tz,"week_start":week_start},
        "query":{"kind":"aggregate","select":[{"as":"n","fn":"count"}]}
    });
    from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap().time
}

/// (from, to) as RFC 3339 strings.
fn at(time: &Time, now: &str, resolution: u64) -> (String, String) {
    let window = resolve(time, resolution, &FixedClock::parse(now).unwrap()).unwrap();
    (window.from.to_string(), window.to.to_string())
}
fn check(time: &Time, now: &str, from: &str, to: &str) {
    assert_eq!(
        at(time, now, 60),
        (from.to_owned(), to.to_owned()),
        "now={now} {time:?}"
    );
}

#[test]
fn committed_fixtures_resolve_to_their_expected_effective_window() {
    // The expected values are authoritative and were verified against the IANA database. This
    // reads them from expected.json and never adjusts them.
    let mut checked = 0;
    for entry in fs::read_dir(conformance()).unwrap() {
        let dir = entry.unwrap().path();
        let spec_path = dir.join("spec.json");
        if !spec_path.is_file() {
            continue;
        }
        let bytes = fs::read(&spec_path).unwrap();
        let spec = from_slice(&bytes).unwrap_or_else(|e| panic!("{}: {e}", spec_path.display()));
        let relative = matches!(spec.time.window, astrolab::spec::TimeWindow::Relative(_));
        let clock = fixture_clock(&dir);
        if !relative {
            continue;
        }
        // A relative window without `now` is an authoring error, never a wall-clock fallback.
        let clock = clock.unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let expected: Value =
            serde_json::from_slice(&fs::read(dir.join("expected.json")).unwrap()).unwrap();
        let window = resolve(&spec.time, 60, &clock).unwrap();
        let want = &expected["meta"]["effective_window"];
        assert_eq!(
            serde_json::to_value(window).unwrap(),
            *want,
            "{}",
            dir.display()
        );
        checked += 1;
    }
    assert!(
        checked >= 2,
        "expected the two relative-window fixtures, found {checked}"
    );
}

/// The frozen clock a fixture declares with `now = "..."` (A10).
fn fixture_clock(dir: &std::path::Path) -> Result<FixedClock, String> {
    let text = fs::read_to_string(dir.join("fixture.toml")).map_err(|e| e.to_string())?;
    clock_from_fixture_toml(&text)
}
fn clock_from_fixture_toml(text: &str) -> Result<FixedClock, String> {
    let table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let now = table
        .get("now")
        .and_then(toml::Value::as_str)
        .ok_or("fixture authoring error: a relative-window fixture needs `now = \"...\"`")?;
    FixedClock::parse(now).map_err(|e| e.to_string())
}

#[test]
fn a_relative_window_fixture_without_now_is_an_authoring_error() {
    assert!(clock_from_fixture_toml("name = \"x\"").is_err());
    assert!(clock_from_fixture_toml("now = 5").is_err());
    assert!(clock_from_fixture_toml("now = \"yesterday\"").is_err());
    assert!(clock_from_fixture_toml("now = \"2026-12-04T09:30:17Z\"").is_ok());
}

#[test]
fn dst_spring_forward_fixture_numbers() {
    let time = time_of(json!({"days":7}), "day", "America/New_York");
    check(
        &time,
        "2026-03-10T15:30:17Z",
        "2026-03-04T05:00:00Z",
        "2026-03-10T15:30:00Z",
    );
    // from and to have different UTC offsets; six full buckets span 143 hours, not 144.
    let window = resolve(
        &time,
        60,
        &FixedClock::parse("2026-03-10T15:30:17Z").unwrap(),
    )
    .unwrap();
    let to_start = 1_773_115_200_000_000_i64; // 2026-03-10T04:00:00Z, local midnight in EDT
    assert_eq!((to_start - window.from.micros()) / 3_600_000_000, 143);
}

#[test]
fn africa_cairo_fixture_numbers() {
    let time = time_of(json!({"days":3}), "day", "Africa/Cairo");
    check(
        &time,
        "2026-12-04T09:30:17Z",
        "2026-12-01T22:00:00Z",
        "2026-12-04T09:30:00Z",
    );
}

#[test]
fn matched_units_start_at_the_current_bucket_and_go_back_n_minus_one() {
    // days/day: today plus the previous N-1 full calendar days.
    let utc_days = time_of(json!({"days":30}), "day", "UTC");
    check(
        &utc_days,
        "2026-12-04T09:30:17Z",
        "2026-11-05T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"days":1}), "day", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"minutes":5}), "minute", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T09:26:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"hours":3}), "hour", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T07:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    // weeks/week honours week_start: 2026-12-04 is a Friday.
    check(
        &time_with(json!({"weeks":2}), "week", "UTC", "monday"),
        "2026-12-04T09:30:17Z",
        "2026-11-23T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_with(json!({"weeks":2}), "week", "UTC", "sunday"),
        "2026-12-04T09:30:17Z",
        "2026-11-22T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    // months/month.
    check(
        &time_of(json!({"months":3}), "month", "UTC"),
        "2026-03-31T10:00:17Z",
        "2026-01-01T00:00:00Z",
        "2026-03-31T10:00:00Z",
    );
    // Zones with non-whole-hour offsets align to the local wall clock.
    check(
        &time_of(json!({"hours":2}), "hour", "Asia/Kolkata"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T08:30:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"hours":1}), "hour", "Asia/Kathmandu"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T09:15:00Z",
        "2026-12-04T09:30:00Z",
    );
}

#[test]
fn bucket_none_subtracts_n_units_from_to() {
    check(
        &time_of(json!({"days":7}), "none", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-11-27T09:30:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"hours":36}), "none", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-02T21:30:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"minutes":90}), "none", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T08:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"weeks":2}), "none", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-11-20T09:30:00Z",
        "2026-12-04T09:30:00Z",
    );
    // Calendar days in a DST zone: 7 days across spring-forward is 167 hours, not 168.
    let ny = time_of(json!({"days":7}), "none", "America/New_York");
    check(
        &ny,
        "2026-03-10T15:30:17Z",
        "2026-03-03T16:30:00Z",
        "2026-03-10T15:30:00Z",
    );
    // Hours are exact durations even across a transition: 24 h is 24 h.
    let hours = time_of(json!({"hours":24}), "none", "America/New_York");
    check(
        &hours,
        "2026-03-09T15:30:17Z",
        "2026-03-08T15:30:00Z",
        "2026-03-09T15:30:00Z",
    );
    check(
        &time_of(json!({"days":1}), "none", "America/New_York"),
        "2026-03-09T15:30:17Z",
        "2026-03-08T15:30:00Z",
        "2026-03-09T15:30:00Z",
    );
}

#[test]
fn mismatched_units_align_the_start_of_the_shifted_instant() {
    // days 10, bucket week: to - 10 days = Tue 2026-11-24 09:30, whose week starts Mon 11-23.
    check(
        &time_with(json!({"days":10}), "week", "UTC", "monday"),
        "2026-12-04T09:30:17Z",
        "2026-11-23T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_with(json!({"days":10}), "week", "UTC", "sunday"),
        "2026-12-04T09:30:17Z",
        "2026-11-22T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"weeks":2}), "day", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-11-20T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"hours":5}), "day", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"days":40}), "month", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-10-01T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"minutes":90}), "hour", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T08:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"minutes":20}), "five_minutes", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T09:10:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"minutes":50}), "fifteen_minutes", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-12-04T08:30:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"days":100}), "quarter", "UTC"),
        "2026-12-04T09:30:17Z",
        "2026-07-01T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    check(
        &time_of(json!({"months":14}), "year", "UTC"),
        "2026-12-04T09:30:17Z",
        "2025-01-01T00:00:00Z",
        "2026-12-04T09:30:00Z",
    );
    // five_minutes is not the same unit as `minutes`, so a matched-unit offset is not applied.
    check(
        &time_of(json!({"minutes":5}), "five_minutes", "UTC"),
        "2026-12-04T09:33:17Z",
        "2026-12-04T09:25:00Z",
        "2026-12-04T09:33:00Z",
    );
    // Mismatch inside a DST zone: weeks 1, bucket day.
    check(
        &time_of(json!({"weeks":1}), "day", "America/New_York"),
        "2026-03-10T15:30:17Z",
        "2026-03-03T05:00:00Z",
        "2026-03-10T15:30:00Z",
    );
}

#[test]
fn months_clamp_to_the_end_of_a_shorter_month() {
    let one = time_of(json!({"months":1}), "none", "UTC");
    check(
        &one,
        "2026-03-31T10:00:17Z",
        "2026-02-28T10:00:00Z",
        "2026-03-31T10:00:00Z",
    );
    check(
        &one,
        "2028-03-31T10:00:17Z",
        "2028-02-29T10:00:00Z",
        "2028-03-31T10:00:00Z",
    );
    check(
        &one,
        "2026-05-31T10:00:17Z",
        "2026-04-30T10:00:00Z",
        "2026-05-31T10:00:00Z",
    );
    check(
        &one,
        "2026-03-30T10:00:17Z",
        "2026-02-28T10:00:00Z",
        "2026-03-30T10:00:00Z",
    );
    check(
        &time_of(json!({"months":12}), "none", "UTC"),
        "2028-02-29T10:00:17Z",
        "2027-02-28T10:00:00Z",
        "2028-02-29T10:00:00Z",
    );
    // Never 2 or 3 March.
    let window = resolve(
        &one,
        60,
        &FixedClock::parse("2026-03-31T10:00:17Z").unwrap(),
    )
    .unwrap();
    assert!(window.from.to_string().starts_with("2026-02-28"));
    // Clamping happens on the local wall clock of the named zone.
    check(
        &time_of(json!({"months":1}), "none", "Africa/Cairo"),
        "2026-03-31T21:30:17Z",
        "2026-02-28T21:30:00Z",
        "2026-03-31T21:30:00Z",
    );
}

#[test]
fn cache_resolution_floors_to_and_zero_disables_flooring() {
    let time = time_of(json!({"hours":1}), "none", "UTC");
    let now = "2026-12-04T09:30:17.5Z";
    assert_eq!(
        at(&time, now, 0),
        (
            "2026-12-04T08:30:17.5Z".into(),
            "2026-12-04T09:30:17.5Z".into()
        )
    );
    assert_eq!(at(&time, now, 1).1, "2026-12-04T09:30:17Z");
    assert_eq!(at(&time, now, 60).1, "2026-12-04T09:30:00Z");
    assert_eq!(at(&time, now, 300).1, "2026-12-04T09:30:00Z");
    assert_eq!(at(&time, now, 900).1, "2026-12-04T09:30:00Z");
    assert_eq!(at(&time, now, 3_600).1, "2026-12-04T09:00:00Z");
    assert_eq!(at(&time, now, 86_400).1, "2026-12-04T00:00:00Z");
    // Two calls within one resolution slot resolve to the same window (the A8 cache-key point).
    assert_eq!(
        at(&time, "2026-12-04T09:30:01Z", 60),
        at(&time, "2026-12-04T09:30:59Z", 60)
    );
    assert_ne!(
        at(&time, "2026-12-04T09:30:59Z", 60),
        at(&time, "2026-12-04T09:31:00Z", 60)
    );
    // Flooring is towards negative infinity, also before the epoch.
    let before = FixedClock::from_micros(-1);
    assert_eq!(
        resolve(&time, 60, &before).unwrap().to.to_string(),
        "1969-12-31T23:59:00Z"
    );
}

#[test]
fn config_resolution_is_what_drives_flooring() {
    let time = time_of(json!({"hours":1}), "none", "UTC");
    let clock = FixedClock::parse("2026-12-04T09:30:17.5Z").unwrap();
    let default = Config::default();
    assert_eq!(default.cache.resolution, 60);
    assert_eq!(
        default
            .resolve_window(&time, &clock)
            .unwrap()
            .to
            .to_string(),
        "2026-12-04T09:30:00Z"
    );
    let exact = Config::from_toml("[cache]\nresolution = 0\n").unwrap();
    assert_eq!(
        exact.resolve_window(&time, &clock).unwrap().to.to_string(),
        "2026-12-04T09:30:17.5Z"
    );
    let hourly = Config::from_toml("[cache]\nresolution = 3600\n").unwrap();
    assert_eq!(
        hourly.resolve_window(&time, &clock).unwrap().to.to_string(),
        "2026-12-04T09:00:00Z"
    );
}

#[test]
fn dst_fall_back_ambiguous_hour_takes_the_earlier_instant_and_hours_are_exact() {
    // America/New_York leaves DST on 2026-11-01 at 06:00Z: 01:00-02:00 local happens twice.
    // 06:30Z is the SECOND 01:30 (EST). An hour bucket truncates within its own occurrence.
    let hour = time_of(json!({"hours":1}), "hour", "America/New_York");
    check(
        &hour,
        "2026-11-01T06:30:17Z",
        "2026-11-01T06:00:00Z",
        "2026-11-01T06:30:00Z",
    );
    check(
        &hour,
        "2026-11-01T05:30:17Z",
        "2026-11-01T05:00:00Z",
        "2026-11-01T05:30:00Z",
    );
    // Hours are exact durations, so three hours back crosses the repeated hour.
    let three = time_of(json!({"hours":3}), "hour", "America/New_York");
    check(
        &three,
        "2026-11-01T06:30:17Z",
        "2026-11-01T04:00:00Z",
        "2026-11-01T06:30:00Z",
    );
    // The 25-hour day: Nov 1 local midnight is EDT (04:00Z), Nov 2 local midnight is EST (05:00Z).
    let days = time_of(json!({"days":2}), "day", "America/New_York");
    check(
        &days,
        "2026-11-02T12:00:17Z",
        "2026-11-01T04:00:00Z",
        "2026-11-02T12:00:00Z",
    );
    // RULE: a calendar subtraction that lands inside the repeated hour takes the EARLIER instant.
    // 2026-11-02 01:30 EST - 1 day = 2026-11-01 01:30 local, which is 05:30Z (EDT) or 06:30Z (EST).
    let none = time_of(json!({"days":1}), "none", "America/New_York");
    check(
        &none,
        "2026-11-02T06:30:17Z",
        "2026-11-01T05:30:00Z",
        "2026-11-02T06:30:00Z",
    );
    // Cuba falls back at 01:00 to 00:00, so LOCAL MIDNIGHT repeats: the bucket start is the first
    // midnight (00:00 CDT, 04:00Z), not the second (00:00 CST, 05:00Z).
    let havana = time_of(json!({"days":1}), "day", "America/Havana");
    check(
        &havana,
        "2026-11-01T18:00:17Z",
        "2026-11-01T04:00:00Z",
        "2026-11-01T18:00:00Z",
    );
}

#[test]
fn dst_spring_forward_gap_shifts_forward() {
    // America/Havana springs forward at 00:00, so local midnight does not exist on 2026-03-08.
    // The bucket start is the instant the gap is skipped to: 05:00Z (== 01:00 CDT).
    let havana = time_of(json!({"days":1}), "day", "America/Havana");
    check(
        &havana,
        "2026-03-08T12:00:17Z",
        "2026-03-08T05:00:00Z",
        "2026-03-08T12:00:00Z",
    );
    // A nonexistent wall-clock time reached by calendar subtraction (02:30 on 2026-03-08 in
    // New York) shifts forward by the gap to 03:30 EDT = 07:30Z.
    let ny = time_of(json!({"days":1}), "none", "America/New_York");
    check(
        &ny,
        "2026-03-09T06:30:17Z",
        "2026-03-08T07:30:00Z",
        "2026-03-09T06:30:00Z",
    );
}

#[test]
fn a_window_on_an_exact_bucket_boundary_is_empty_not_an_error() {
    let time = time_of(json!({"days":1}), "day", "UTC");
    let window = resolve(
        &time,
        60,
        &FixedClock::parse("2026-12-04T00:00:00Z").unwrap(),
    )
    .unwrap();
    assert_eq!(window.from, window.to);
}

#[test]
fn absolute_windows_pass_through_rendered_in_utc() {
    let doc = json!({
        "spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-11-04T00:00:00+02:00","to":"2026-12-04T00:00:00.5Z","timezone":"Africa/Cairo"},
        "query":{"kind":"aggregate","select":[{"as":"n","fn":"count"}]}
    });
    let spec = from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap();
    // The clock is irrelevant to an absolute window.
    let window = resolve(&spec.time, 60, &FixedClock::from_micros(0)).unwrap();
    assert_eq!(window.from.to_string(), "2026-11-03T22:00:00Z");
    assert_eq!(window.to.to_string(), "2026-12-04T00:00:00.5Z");
}

#[test]
fn the_effective_window_serializes_as_rfc3339_utc() {
    let time = time_of(json!({"days":3}), "day", "Africa/Cairo");
    let window = resolve(
        &time,
        60,
        &FixedClock::parse("2026-12-04T09:30:17Z").unwrap(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(window).unwrap(),
        json!({"from":"2026-12-01T22:00:00Z","to":"2026-12-04T09:30:00Z"})
    );
}

#[test]
fn extreme_clocks_return_errors_and_never_panic() {
    for micros in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX] {
        for last in [
            json!({"days":3650}),
            json!({"months":120}),
            json!({"minutes":1}),
            json!({"weeks":520}),
        ] {
            for bucket in ["none", "day", "month", "year", "hour", "week"] {
                let time = time_of(last.clone(), bucket, "Pacific/Kiritimati");
                for resolution in [0, 60] {
                    let _ = resolve(&time, resolution, &FixedClock::from_micros(micros));
                }
            }
        }
    }
    // Year 0000 and 9999 edges: an unrepresentable result is an error, not a wrapped value.
    let time = time_of(json!({"months":120}), "none", "UTC");
    assert!(
        resolve(
            &time,
            60,
            &FixedClock::from_micros(astrolab::timestamp::MIN_MICROS)
        )
        .is_err()
    );
    assert!(
        resolve(
            &time,
            60,
            &FixedClock::from_micros(astrolab::timestamp::MAX_MICROS + 1)
        )
        .is_err()
    );
}

#[test]
fn the_system_clock_is_a_real_clock_and_the_fixed_clock_is_exact() {
    let now = SystemClock.now_micros();
    assert!(
        now > 1_790_000_000_000_000,
        "system clock looks wrong: {now}"
    ); // after Sept 2026
    assert!(SystemClock.now_micros() >= now);
    assert_eq!(FixedClock::from_micros(42).now_micros(), 42);
    assert!(FixedClock::parse("not a time").is_err());
    assert_eq!(
        FixedClock::parse("2026-12-04T09:30:17Z")
            .unwrap()
            .now_micros(),
        1_796_376_617_000_000
    );
}

#[test]
fn only_the_clock_module_reads_the_wall_clock() {
    // A10: the core must not read the wall clock directly. Anything that needs "now" takes a
    // `Clock`, so a fixture can freeze it.
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src];
    let forbidden = [
        "SystemTime::now",
        "Instant::now",
        "Utc::now",
        "Local::now",
        "UNIX_EPOCH",
    ];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|n| n != "clock.rs")
            {
                let text = fs::read_to_string(&path).unwrap();
                for needle in forbidden {
                    // Doc comments may name them; code may not.
                    let code = text
                        .lines()
                        .filter(|l| !l.trim_start().starts_with("//"))
                        .any(|l| l.contains(needle));
                    assert!(
                        !code,
                        "{} reads the wall clock via {needle}",
                        path.display()
                    );
                }
            }
        }
    }
}
