# retention-dst-cairo

Daily cohorts of `signup`, `login` on day 1, in `Africa/Cairo`. Egypt leaves summer time at the end
of Thursday 2026-10-29: at 24:00 (+03:00) clocks go back to 23:00 (+02:00).

## Local days

| day | from | to | length |
| --- | --- | --- | --- |
| 10-28 | 10-27T21:00Z | 10-28T21:00Z | 24 h |
| 10-29 | 10-28T21:00Z | 10-29T22:00Z | 25 h |
| 10-30 | 10-29T22:00Z | 10-30T22:00Z | 24 h |

The window is exactly 10-28 and 10-29. Events are read to the end of 10-30:
`effective_window` = `[2026-10-27T21:00Z, 2026-10-30T22:00Z)`. All **10** lines are in scanned
partitions (UTC days 10-28 to 10-30).

## Members and returns

| identity | signup | local | login | local | returned on day 1 |
| --- | --- | --- | --- | --- | --- |
| d4 | 28T10:00Z | 28 13:00 | 29T22:00Z | 30 00:00 | no, that is day 2 |
| d1 | 28T20:30Z | 28 23:30 | 29T21:30Z | 29 23:30 (+02) | yes. At a fixed +03 it would be the 30th |
| d2 | 28T21:30Z | 29 00:30 (the 28th in UTC) | 29T22:30Z | 30 00:30 | yes |
| d5 | 29T10:00Z | 29 13:00 | 30T10:00Z | 30 12:00 | yes |
| d3 | 29T21:30Z | 29 23:30 (+02) | 30T22:00Z | 31 00:00 | no: the look-ahead ends there, exclusive |

Cohort 10-28: d1, d4: 1 of 2. Cohort 10-29: d2, d3, d5: 2 of 3. Both labels carry +03:00, the
offset at the start of the day.
