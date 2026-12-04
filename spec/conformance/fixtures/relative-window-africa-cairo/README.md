# relative-window-africa-cairo

The project's own example timezone. Egypt is `EET (+02:00)` in December (it observes DST from late
April to late October, so this window is standard time throughout).

## Resolution

Frozen `now = 2026-12-04T09:30:17Z`.

1. `to` = floored to 60 s = **`2026-12-04T09:30:00Z`** (local `11:30` on 12-04).
2. `start_of_bucket(to)` = `2026-12-04T00:00:00+02:00` = **`2026-12-03T22:00:00Z`**.
3. `last.days = 3`, units match the bucket, so
   `from = start_of_bucket(to) - 2 days` = `2026-12-02T00:00:00+02:00` = **`2026-12-01T22:00:00Z`**.

Three buckets: 12-02, 12-03, 12-04.

## Why this fixture catches a real bug

Every boundary is at `22:00Z` the previous day, not UTC midnight. The event at
`2026-12-01T22:00:00Z` is the **first** event of the 12-02 bucket; an implementation that buckets
in UTC would place it on 12-01 — outside the window entirely — and report `n = 1` for 12-02
instead of `2`. The counts differ, so the failure is visible rather than a cosmetic label
difference.

The event at `2026-12-02T21:59:00Z` (`23:59` local) and the one at `22:00:00Z` (`00:00` local next
day) sit one minute apart across a bucket boundary, pinning it exactly.

`rows_scanned = 6`; the two out-of-window events are parsed and counted before predicates.
