# threshold-sliding-evasion

Pins **A5**: the reason sliding windows are in v1 rather than deferred.

Threshold is `count >= 20` over `window_seconds = 600`, grouped by `remote_addr`.

## The evasion pattern

`203.0.113.7` sends **19** failures at `00:09:00`–`00:09:54` (3 s apart) and **19** more at
`00:10:00`–`00:10:54`. Tumbling windows are epoch-aligned, so the boundary falls exactly at
`00:10:00`:

| Tumbling window | Count | Breach at >= 20? |
| --- | --- | --- |
| `[00:00:00, 00:10:00)` | 19 | no |
| `[00:10:00, 00:20:00)` | 19 | no |

**Tumbling reports nothing at all** — see the companion fixture
`threshold-tumbling-misses-evasion`, whose expected output is zero rows. An attacker who paces
19 per window is invisible forever.

## What sliding sees

The window is `(t - 600s, t]`, evaluated at every event:

- At `t = 00:10:00` the window is `(00:00:00, 00:10:00]` — all 19 of batch A plus this event = **20**,
  so `first_breach_at = 2026-12-03T00:10:00Z`.
- At `t = 00:10:54` the window is `(00:00:54, 00:10:54]`. Batch A's earliest event is `00:09:00`,
  which is later than `00:00:54`, so **nothing has been evicted**: 19 + 19 = **38**. That is the
  peak, over `peak_window_start = 00:00:54` to `peak_window_end = 00:10:54`.

One row per breaching group (not per window), carrying when it started and how bad it got.

## The benign group

`198.51.100.4` sends 5 failures and never breaches, so it is **absent** from the output. A
non-breach is an absent row, never `breached: false` — an empty result means "no breach".

`rows_scanned = 43` (19 + 19 + 5), counted before the event-name and threshold predicates.
