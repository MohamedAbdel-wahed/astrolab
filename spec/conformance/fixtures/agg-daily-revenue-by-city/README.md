# agg-daily-revenue-by-city

Exact-money daily revenue per city. Window `2026-11-04T00:00:00Z` (inclusive) →
`2026-11-07T00:00:00Z` (**exclusive**), `bucket = day`, `timezone = UTC`,
`events = ["order_paid"]`, ordered by `bucket` asc then `city` asc.

## What each input line exercises

`amount` is **integer minor units** at scale 2, so `10000` is 100.00 EGP
(`spec/v1/semantics.md §11`).

| Line | Why it is here |
| --- | --- |
| 1–3 | three paid orders on 11-04, two cities; line 3 at `23:59:59` proves the day boundary |
| 4 | `00:00:00` on 11-05 — proves a bucket's lower edge belongs to that bucket |
| 5 | second Alexandria order on 11-05 |
| 6 | `product_viewed` — excluded by the event filter, but still counted in `rows_scanned` |
| 7 | **deliberately malformed JSON** (truncated) → `skipped_lines = 1`, not counted in `rows_scanned` |
| 8 | 11-05 Cairo order |
| 9–11 | 11-06 orders; line 11 at `23:59:59` is the last in-window event |
| 12 | `2026-11-07T00:00:00Z` — **at the exclusive upper bound, so excluded**. Its 99900 must not appear in any sum. |

## Hand computation

```
11-04  Alexandria  5000
11-04  Cairo       10000 + 2550 = 12550
11-05  Alexandria  7500
11-05  Cairo       4000 + 6000  = 10000
11-06  Alexandria  3000 + 2025  = 5025
11-06  Cairo       20000
```

`rows_scanned = 11` (12 lines read, 1 unparseable). `skipped_lines = 1`.
Invariant: `rows_scanned + skipped_lines == lines read`.

## What this fixture pins

1. **`to` is exclusive.** If an implementation includes line 12, Cairo on 11-06 becomes 119900
   instead of 20000 — a loud, unmistakable failure rather than a subtle one.
2. **Money is exact and compared as a string.** No tolerance applies
   (`spec/v1/semantics.md §6`). An implementation that routes money through `f64` can still pass
   at these magnitudes, so this fixture does **not** prove exactness on its own — see below.
3. **`rows_scanned` counts parsed records before predicates**, so the excluded
   `product_viewed` row still counts.
4. **`meta.columns` is part of the contract**, including `currency` and `scale`.

## Known gap, to be closed in Phase 2

These magnitudes are small enough that an `f64` implementation would produce identical results.
A companion fixture must exercise sums beyond 2^53 minor units to actually prove exact `i64`
arithmetic, plus a case that triggers `arithmetic_overflow` near `i64::MAX`. Tracked as a Phase 2
task; this fixture alone must not be read as proof of exactness.
