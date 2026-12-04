# threshold-tumbling-misses-evasion

The negative half of `threshold-sliding-evasion`. **Identical input, identical threshold, only
`window_mode` differs.**

Expected output: **zero rows.** Each epoch-aligned 10-minute window contains exactly 19 failures,
below the threshold of 20.

This fixture exists so the evasion is a *tested fact* rather than an argument in a design
document. If an implementation returns a row here, its tumbling windows are not epoch-aligned
(decision D15) and the two fixtures no longer demonstrate anything.

Keeping this fixture passing is also what stops anyone "fixing" tumbling to be more sensitive:
tumbling is correct as specified, and sliding is the mode that catches paced attacks.
