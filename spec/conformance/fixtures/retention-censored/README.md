# retention-censored

Weekly cohorts (weeks start on Monday) of `session_start`, offsets 0, 1 and 7 days, UTC, window
`[2026-11-02, 2026-11-10)`. `return_event` is omitted, so the return event is the cohort event.
Frozen `now = 2026-11-10T12:00:00Z`. Semantics section 15.

## Look-ahead

End of 11-09 plus 7 days is past now, so it is capped: `effective_window` =
`[2026-11-02T00:00Z, 2026-11-10T12:00Z)`. All **11** lines are in scanned partitions.

## Censoring (D14)

An offset day has fully elapsed when the midnight that ends it is not after now, so 11-09 is the
last complete day. `cohort_size` counts only identities whose offset day is complete.

| identity | first day | offset 0 | offset 1 | offset 7 |
| --- | --- | --- | --- | --- |
| c1 | 11-02 | yes | 11-03 yes | 11-09 yes |
| c2 | 11-02 | yes | 11-03 no | 11-09 no |
| c5 | 11-03 | yes | 11-04 no | 11-10 incomplete (it has an event, still excluded) |
| c6 | 11-07 | yes | 11-08 yes | 11-14 incomplete |
| c3 | 11-09 | yes | 11-10 incomplete (it has an event, still excluded) | 11-16 incomplete |
| c4 | 11-09 | yes | 11-10 incomplete | 11-16 incomplete |

The first cohort event is itself an occurrence of the return event during day 0, so offset 0 is
returned by every eligible identity.

Week of 11-02 (c1, c2, c5, c6): offset 0 4/4, offset 1 2/4, offset 7 1/2 and censored.
Week of 11-09 (c3, c4): offset 0 2/2; offsets 1 and 7 have nobody eligible: size 0, `rate` null,
censored.
