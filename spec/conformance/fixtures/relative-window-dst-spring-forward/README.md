# relative-window-dst-spring-forward

Pins **A3** (the core resolves relative windows), **A8** (`to` floored to `cache.resolution`),
**A10** (frozen clock) and DST-correct bucketing.

## Resolution, step by step

Frozen `now = 2026-03-10T15:30:17Z`.

1. `to` = now floored to 60 s = **`2026-03-10T15:30:00Z`**.
2. In `America/New_York` that is `11:30` on 03-10, which is EDT (`-04:00`).
3. `start_of_bucket(to)` = local midnight 03-10 = `2026-03-10T00:00:00-04:00` = `04:00:00Z`.
4. `last.days = 7` and the bucket unit is `day`, so the units match:
   `from = start_of_bucket(to) - (7 - 1) days` = local midnight **03-04**, which is EST (`-05:00`)
   = **`2026-03-04T05:00:00Z`**.

Seven day buckets: 03-04 through 03-10, with no partial bucket at the start.

Note that `from` and `to` have **different UTC offsets** (`-05:00` vs `-04:00`), and the six full
buckets span **143 hours, not 144** — the 03-08 bucket is 23 hours long. That is correct, and it is
precisely what UTC-based bucketing would get wrong.

## What each event proves

| UTC | Local | Bucket | Why it is here |
| --- | --- | --- | --- |
| 03-04 04:59 | 23:59 EST 03-03 | — | one minute before `from`; must be **excluded** |
| 03-04 05:00 | 00:00 EST 03-04 | 03-04 | `from` is **inclusive** |
| 03-05 04:59 | 23:59 EST 03-04 | 03-04 | pre-DST day boundary sits at `05:00Z` |
| 03-05 05:00 | 00:00 EST 03-05 | 03-05 | same boundary, other side |
| 03-08 06:59 | 01:59 EST 03-08 | 03-08 | last instant before the gap |
| 03-08 07:00 | 03:00 EDT 03-08 | 03-08 | **02:00 local never happens**; still the same day |
| 03-09 03:59 | 23:59 EDT 03-08 | 03-08 | post-DST day boundary moved to `04:00Z` |
| 03-09 04:00 | 00:00 EDT 03-09 | 03-09 | same boundary, other side |
| 03-10 15:00 | 11:00 EDT 03-10 | 03-10 | inside the partial current bucket |
| 03-10 15:30 | 11:30 EDT 03-10 | — | **equals `to`**, which is exclusive |

## Expected

Counts 2, 1, 3, 1, 1 for 03-04, 03-05, 03-08, 03-09, 03-10. **03-06 and 03-07 are absent**: v1
does not gap-fill empty buckets (decision A11).

`rows_scanned = 10` — every line parsed, counted before predicates, including the two excluded by
the window.
