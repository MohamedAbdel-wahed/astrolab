# Reading log entries: the `entries` operation and the log viewer

Binding for the engine and the three adapters. The engine reads, filters, masks and pages; an adapter only asks and
draws. No adapter opens a log file.

## Request

Daemon: `op: "entries"`. CLI: `astrolab entries [--config F]`, the payload on stdin, the result on stdout, like `query`.
It is query-like (takes a query slot, obeys `timeout_ms` and `max_response_bytes`) and idempotent. The payload is a
closed object; an unknown member, a wrong type or a value out of range is `spec_invalid`.

| Member | Type | Meaning |
| --- | --- | --- |
| `source` | string, required | A configured source of kind `logs`. Anything else: `source_unknown` |
| `mode` | `"list"` (default), `"groups"`, `"entry"` | See below |
| `id` | string | Required in mode `entry`, refused otherwise. An entry's `id` |
| `from`, `to` | RFC 3339 | `from` included, `to` excluded. Either may be absent |
| `levels` | list of 1 to 16 names | Any of these levels, whatever their case. Not for `nginx` |
| `status_min`, `status_max` | 100 to 599 | `nginx` only, both ends included |
| `path` | string, 1 to 512 bytes | `nginx` and `nginx_error` only: part of the path |
| `ip` | string, 1 to 64 bytes | `nginx` and `nginx_error` only: the client's address, exactly as the log wrote it |
| `min_seconds` | number, 0 or more | `nginx` only: `request_time` at least this |
| `search` | string, 1 to 200 bytes | Part of what the entry shows, ASCII letters in either case |
| `limit` | 1 to 200, default 50 | Entries, or groups |
| `offset` | 0 to 100000 | Modes `list` and `groups`: pass over this many first. With a `cursor`, counted from there |
| `count` | 1 to 10000 | Modes `list` and `groups`: also say how many follow, counting at most this many |
| `cursor` | string | Mode `list` only: `next` of an earlier answer to the same question |

A filter that the source's parser has no field for is `spec_invalid`.

## Answer

```jsonc
{ "source": "app_log", "parser": "laravel",        // or "nginx", "jsonl", "nginx_error"
  "entries": [ … ],          // modes list and entry, newest first; entry: one or none
  "groups": [ … ],           // mode groups, the most recent first
  "next": "…" ,              // list: how to go on, or null when there is nothing older
  "complete": true,          // false: stopped after reading its share of bytes, not at the end
  "reached": "2026-12-24T09:00:00Z",  // the oldest time looked at, or null
  "unreadable_lines": 0,     // lines that belong to no entry
  "remaining": 120,          // only with `count`: how many entries, or groups, follow these
  "remaining_exact": true }  // only with `count`: false when there may be more than that
```

Pages by number: the first page's `next` with `offset` 0, 50, 100 is page 2, 3, 4. What is logged meanwhile does not move them.

A Laravel or JSON entry: `id`, `ts`, `level`, `channel`, `message`, `truncated` (the message was cut to 500 characters, or
the entry has details). An nginx entry: `id`, `ts`, `method`, `path`, `endpoint`, `status`, `bytes`, `seconds`, `ip`.

Mode `entry` adds, for Laravel and JSON: the whole `message`, `context` (any JSON or null), `trace` (a list of lines, or
empty) and `exception` (`{"class","message","file","line"}`, each may be null, or null altogether); for nginx: `target`,
`protocol`, `referer`, `user_agent`, `user`. An id that is no longer there gives an empty `entries`.

When `context.exception` was read into `exception` and `trace`, the context does not repeat it (a context with nothing
else is `{}`). It stays when it could not be read, when the record was cut, and when it has members that `exception` and
`trace` have no place for. `exception.code` (an integer, or text as Laravel writes it) is there when the code is not 0.

A group: `id` (its latest entry), `level`, `channel`, `message` (the latest), `count`, `first`, `last`. Two entries are in
one group when level and channel agree and the first line of the message agrees after numbers, hexadecimal ids, UUIDs and
quoted text are taken out. A number with `.` or `,` inside it (`3.1`, `1,250`, a version, an address) is one number. For `nginx`, the same `status`, `method` and `endpoint`, which are its members instead.

## nginx's error log

The parser of the source is `nginx_error`. An entry: `id`, `ts`, `level`, `channel` (always `nginx`), `message`,
`truncated`, and `method`, `path`, `ip` where the line has them. Mode `entry` adds the whole `message` and, where the
line has them, `target`, `protocol`, `endpoint`, `server`, `host`, `upstream` and `referer`. A member the line does not
have is left out. There is no `context`, `trace` or `exception`. Groups are as for Laravel.

- The levels have Laravel's names: `warn` is `warning`, `crit` is `critical`, `emerg` is `emergency`; `debug`, `info`,
  `notice`, `error` and `alert` as they are.
- The file has no zone in its times: they are read in the source's `timezone`.
- `message` is the text without the process, the connection (`*56`) and the members nginx appends
  (`, client: …, server: …, request: "…", upstream: "…", host: "…", referrer: "…"`), which become `ip`, `server`,
  `method`, `target`, `path`, `protocol`, `upstream`, `host` and `referer`. `endpoint` follows the source's
  `endpoint_rules`, as in the access log.
- Lines that do not start with a time and a level belong to the entry before them (PHP's messages in FastCGI's stderr).
- nginx escapes nothing, and a client chooses its request, host, referrer and often part of the message. So the members
  are read only when the record has **one** `, client: <address>, server: ` and what follows fits the shape to the end.
  Otherwise the whole text is the `message` and there are no members: a client can hide them for its own line, but
  within one line cannot put another address there.
- A line break is not escaped either (`%0A` in a file name reaches the log as a real one). A client that gets one in
  can write lines that look like entries of their own, or split an entry, with any address. Nothing can tell them
  from nginx's: do not block or blame an address on this log alone.
- nginx cuts a line at 2048 bytes. A record that long has no members.
- A `query` on the source has the fields `ts`, `level`, `channel`, `message`, `ip`, `server`, `method`, `path`,
  `endpoint`, `target`, `protocol`, `upstream`, `host`, `referer`. It reads one line at a time: a record of several
  lines is counted once, by its first line, which has no members; its other lines are counted as skipped.

Fields that a non-empty `queryable` of the source leaves out are absent, and `search` does not look at them.

## Reading

- Backwards from the end in blocks, one reader per file, merged by time, newest first. A file whose last change is older
  than what is still wanted is not opened. Compressed files (`.gz`, `.bz2`, `.xz`, `.zst`) are left out.
- One request looks at no more than 64 MiB (list) or 256 MiB (groups, or a list with an `offset`), of which counting
  what follows takes at most 64 MiB, and stops reading after three quarters of
  `timeout_ms`. If it stops there, `complete` is false; a list then has a `next`, even with no entries.
- With `to` and no cursor, the place in a file is found by bisection.
- Laravel and `nginx_error`: lines that do not start an entry belong to the entry before them. An entry longer than `max_record_bytes` is cut,
  never held whole.
- An id and a cursor name a file by its inode and a place in it, never by its name.
- A cursor is at most 2000 characters of `A-Z a-z 0-9 . _ - ~`, so that it can go in a page address. A longer one is
  `spec_invalid`. It names only the files that are partly read; the others are found again by the time of the last
  entry and by their own times. If more files are being written at once than fit (about a hundred), the request is
  refused with `limit_exceeded` (`max_partitions_scanned`, the number that fits); a cursor is never cut.

## Masking

Before anything leaves the engine, in messages, contexts, traces, targets, referers and upstreams: the value after a name that
contains password, passwd, pwd, secret, token, api key, access key, private key, authorization, cookie or cvv; bearer and
basic credentials; a password in a URL; keys of well-known shape (AWS, GitHub, Slack, Stripe, JWT); PEM private keys.
Each becomes `[hidden]`. Search looks at the masked text, so it cannot be used to guess. This is pattern matching: it does
not recognise every secret. It is done for `entries`; the rows of a `query` are not masked, for this or any source.

## The pages

The menu at the left has the pages, and under Logs each source by its name when there is more than one.

Under the dashboard's own path and gate. `ASTROLAB_LOGS_ENABLED=false` removes the log pages, and their link, only.

- `GET /` (the overview) starts with what goes wrong in the logs that have levels: each problem once, the worst level
  first, with its count, its count in the last 24 hours and the nearest line of the application's own code.
- `GET /logs/{source?}`: the time, the search and the level above; then a button for each of the last 7 days,
  a folded chart and the list; on a wide screen the entry that was clicked opens at the right. Query string:
  `range` (24h, 7d, 30d, 90d), `from`+`to` (a day, or a column of the chart), `level[]`, `q`, `view=list|groups`, `page` with `cursor` (where page 2 begins). A bad value is ignored, a bad source is 404.
- `GET /logs/{source}/{id}`: one entry, full, with the message, the request, the trace. Below it, what every log said from
  ten minutes before to half a minute after, in order. That goes by time alone, so other visitors' requests are among it.
  Unknown id: a page that says that it is no longer in the log, with status 404.
- `POST /done` with `done` or `undo` = `{source}/{id}`: marks what that entry is about as done, or takes the mark away. A mark
  covers all that the engine counts as the same (level, channel and kind of message), up to the moment of the mark. Marked
  entries are folded where they stand in the list, come last among "Repeated", and are left out of the overview. One that
  happens after its mark shows again, as "Came back". Kept in `storage/app/astrolab-marks.json`, for everyone who opens the
  dashboard, as hashes and times: no text of the log. The kind of a message is `Marks::kind()`, a copy of `kind_of` in
  `core/src/entries/shape.rs`; `LogViewerEngineTest.php` checks that the two agree.
- `GET /nginx`: how to add nginx's error log, in the menu as "Nginx errors, Add" where there is an nginx and the log is not
  added. It finds the log in nginx's settings by the site's `root`, and says whether the website may read it.
  With `--user=` it shows, asks, and then runs with sudo what opens the files of this log for reading, and what is made in its folder later, since rotation makes
  a new file (`Access.php`); its reach is said. Never a group such as `adm`: it may read nearly every log.
- nginx's access log is not on these pages: it lists requests, nearly all of them fine. `Astrolab::entries()` and reports
  read it. An entry of nginx's error log has its request, and what nginx's words usually mean when they are known ones.
- Everything above the entries stays in place while they scroll. In a low window its upper part gives way, so that some
  entries can always be seen. On a phone it scrolls away with the page.
- The list is first; "Repeated" (groups) is one click away. Both have 50 to a page and numbered pages: the first, those
  around the current one and the last of those counted (5000 entries ahead), and "1 to 50 of 3,012", or "of more than
  5,050" when there are more. When `complete` is false: "Nothing found (or: Looked) back to <reached>. Keep looking",
  which follows `next`; the pages from there have numbers, but not which entries they are.
- It works without JavaScript (a GET form and links). With it: updates itself every 10 s on the first page of the list
  unless paused, and a click on a chart column goes to its time.
- Everything is escaped. The page says that secrets are hidden by pattern and that some may remain.
- An engine that does not know the operation (`unknown_op`, or a usage error from the CLI): "This needs a newer engine".
