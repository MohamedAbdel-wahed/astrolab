# funnel-equal-timestamps

Pins **D9**: timestamps need only be non-decreasing, and ties are ordered by `ingest_seq`.

Both identities have an `a` and a `b` at **the same timestamp**. Only `ingest_seq` separates them:

| Identity | seq order | Result |
| --- | --- | --- |
| u1 | `a`(1) then `b`(2) | `a` sets `best[1]`, then `b` extends it (`t - start = 0 <= W`) -> **step 2** |
| u2 | `b`(3) then `a`(4) | `b` finds `best[1]` unset and does nothing; `a` then sets `best[1]` -> **step 1** |

**step 1 = 2 identities, step 2 = 1.**

This is the fixture that would have caught the error in an earlier draft of these semantics, which
claimed no tiebreak was needed because "any valid subsequence" made order irrelevant. It does not:
a single-pass scan is order-dependent at ties, which is exactly why `ingest_seq` exists.

An implementation that reports step 2 = 2 is ignoring `ingest_seq` and treating equal-timestamp
events as mutually orderable. One that reports step 2 = 0 is requiring strictly increasing
timestamps, which D9 rejects because log sources are second-granularity.
