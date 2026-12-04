# nginx-p95-slowest

Log format: nginx `combined` with `$request_time` appended:
`$remote_addr - $remote_user [$time_local] "$request" $status $body_bytes_sent "$http_referer" "$http_user_agent" $request_time`.
`path` is the request target with the query string removed (`/api/search?q=shoes` -> `/api/search`).
Input has 20 lines: 19 parse, 1 does not (line 7, `-- corrupted line ... --`). All timestamps are inside the window.

## DECISION NEEDING CONFIRMATION: quantile method

`expected.json` assumes **linear interpolation, R-7** (same as `percentile_cont`, NumPy default, Excel `PERCENTILE.INC`):
for n sorted values x[0..n-1], `h = (n-1) * q`, `i = floor(h)`, `result = x[i] + (h - i) * (x[i+1] - x[i])`.
Nothing in the spec or schema fixes this, so it is an assumption. Fixture tag: `quantile_linear_r7`.

The data is built so the two common methods disagree, so this fixture pins the choice:

| endpoint | n | sorted request_time | linear R-7 (assumed) | nearest-rank `x[ceil(q*n)-1]` |
| --- | --- | --- | --- | --- |
| /api/search | 5 | 0.300 0.450 0.600 0.900 1.400 | h=3.8: 0.900 + 0.8*(1.400-0.900) = **1.3** | ceil(4.75)=5 -> 1.4 |
| /api/orders | 11 | 0.120 0.150 0.180 0.210 0.250 0.300 0.350 0.420 0.510 0.800 1.200 | h=9.5: (0.800+1.200)/2 = **1.0** | ceil(10.45)=11 -> 1.2 |
| /health | 3 | 0.001 0.002 0.004 | h=1.9: 0.002 + 0.9*0.002 = **0.0038** | ceil(2.85)=3 -> 0.004 |

Row order (p95 descending: search, orders, health) is the same under both methods.
If nearest-rank is chosen instead, change the three `p95_request_time` values in `expected.json` to 1.4, 1.2, 0.004 and the tag to `quantile_nearest_rank`.
Approximate sketches (t-digest etc.) are not conformant for this fixture; the core must use an exact method.
Floating-point comparison uses relative tolerance 1e-9 (see `../../README.md`).

`requests`: orders 11, search 5, health 3. `rows_scanned` = 19.
