# funnel-abandon-then-convert

Pins **D8(b)**: an identity is credited with the deepest step reachable by *any* valid ordered
subsequence, so a later successful attempt counts.

`within_seconds = 3600`, window `2026-11-10T00:00:00Z` -> `2026-11-11T00:00:00Z`.

## u1 — converts on the second attempt

| Event | Time | Effect under the D8a scan |
| --- | --- | --- |
| product_viewed | 01:00 | `best[1] = 01:00` |
| added_to_cart | 01:10 | 600s <= 3600 -> `best[2] = 01:00` |
| product_viewed | 10:00 | `best[1] = max(01:00, 10:00) = 10:00` (latest-start dominance) |
| added_to_cart | 10:05 | 300s <= 3600 -> `best[2] = 10:00` |
| order_paid | 10:30 | 1800s <= 3600 -> `best[3] = 10:00` |

u1 reaches **step 3**. Under a first-match-from-the-earliest-start rule it would stall at step 2,
because no `order_paid` falls within an hour of 01:00. **That is the discriminating case: an
implementation that reports step 2 for u1 has the wrong semantics, not a rounding problem.**

## u2 — genuinely abandons

Start 02:00, cart 02:10, paid 05:00. 05:00 - 02:00 = 10800s > 3600, so step 3 fails. u2 reaches
**step 2**.

## Expected

step 1 = 2 identities, step 2 = 2, step 3 = 1. Conversions: 1.0 / 1.0, then 0.5 from both start
and previous at step 3.
