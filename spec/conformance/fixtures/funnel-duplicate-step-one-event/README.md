# funnel-duplicate-step-one-event

Pins **consume-once** (D8). Steps are `[x, x]`; the single identity has exactly one `x`.

Under the D8a scan, the inner loop runs `j = 2` **before** `j = 1`. At `j = 2`, `best[1]` is still
unset, so nothing happens; then `j = 1` sets `best[1]`. One event therefore cannot fill both
steps.

**step 1 = 1 identity, step 2 = 0.** An implementation that reports 1 at step 2 has reused a
single event across two steps, which inflates every funnel containing a repeated event.

`conversion_from_start` and `conversion_from_previous` are `0.0` at step 2 (not `null`), because
step 1 has a non-zero denominator.
