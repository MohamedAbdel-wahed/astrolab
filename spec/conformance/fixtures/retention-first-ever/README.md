# retention-first-ever

Daily cohorts of `signup`, followed by `login` on days 1 and 3, `user_id`, UTC, window
`[2026-11-02, 2026-11-05)`, filter `plan = "pro"`. Semantics section 15.

## Layout

The harness stores `input/events.ndjson` as the engine stores events: partitioned by the UTC day of
`ts`, keeping line order (tag `day_partitions`). The last two lines were written last but are older:
late arrivals.

## Look-ahead (D13)

The last instant before `time.to` is on 11-04; the largest offset is 3; events are read up to the
end of 11-07. `meta.effective_window` = `[2026-11-02T00:00Z, 2026-11-08T00:00Z)`.

`rows_scanned` counts the lines in the partitions of that range (history reads are not counted):
11-02: 5, 11-03: 6 + the late `late2` signup = 7, 11-04: 7, 11-05: 3, 11-06: 2, 11-07: 1,
total **25**. 10-20, 10-25 and 11-08 are not scanned.

## Membership (D12)

| identity | first-ever signup | matched in window | member |
| --- | --- | --- | --- |
| a1 | 11-02 | 11-02 | 11-02 |
| a2 | 11-02 23:59:59 | same | 11-02 |
| a3 | 11-03 | 11-03 | 11-03 |
| late2 | 11-03 (the late line; the 11-04 line is newer) | 11-03 | 11-03 |
| r1 | 11-04 | 11-04 | 11-04 |
| old1 | 10-20, before the window | 11-02 | no |
| late1 | 10-25, a late line, before the window | 11-03 | no |
| f1 | 11-02, excluded by the filter | 11-03 | no: the excluded signup still happened |
| t1 | 11-05T00:00 = `time.to` | none | no: `to` is exclusive |

Two events have no `user_id` (one absent, one `null`): `skipped_null_identity` = **2**.

## Returns

| cohort | offset 1 | offset 3 |
| --- | --- | --- |
| 11-02 (a1, a2) | 11-03: a1. a2 logs in on 11-04, which is offset 2 | 11-05: a1 (after `time.to`) |
| 11-03 (a3, late2) | 11-04: a3 and late2 | 11-06: a3 |
| 11-04 (r1) | 11-05: r1 (after `time.to`) | 11-07: r1 |

Every offset day is over long before now, so nothing is censored.
