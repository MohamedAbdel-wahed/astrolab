# funnel-three-step

Steps: `product_viewed` -> `added_to_cart` -> `order_paid`, identity `user_id`, `within_seconds` 86400, mode `ordered`,
window `[2026-11-10T00:00Z, 2026-11-12T00:00Z)`. Input has 15 lines, all parseable. The file is deliberately NOT sorted by time or identity.

| identity | events in window | outcome |
| --- | --- | --- |
| u1 | view 11-10 09:00, cart 09:05, paid 09:30 (plus a later repeat view 09:50) | completes all 3 (30 min) |
| u2 | view 11-10 14:00, cart 14:10, paid 11-11 10:00 (plus noise `page_loaded`) | completes all 3 (20 h = 72000 s <= 86400) |
| u3 | cart 08:00, view 08:10, paid 08:20 | out of order: view at 08:10 has no later cart, reaches step 1 only (would complete under `any_order`) |
| u4 | view 07:00, cart 07:30, paid 11-11 08:00 | step 3 is 25 h = 90000 s after step 1 > 86400, reaches step 2 only |

u3 also has `product_viewed` at `2026-11-09T22:00:00Z`, which is OUTSIDE the window and must be ignored.
If it were counted, u3 would complete view -> cart -> paid inside 1 day and the result would be wrong.
That is why step 3 shows 2, not 3.

Counts: step 1 = 4 (u1..u4), step 2 = 3 (u1, u2, u4), step 3 = 2 (u1, u2). `rows_scanned` = 15.
`within_seconds` is measured from the step-1 event to the last completed step, inclusive of exactly 86400 s.
