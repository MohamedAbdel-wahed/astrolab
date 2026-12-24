# Security and resource limits design

Posture: **the caller is not trusted, and the adapter is not trusted either.** Every control
below is enforced in the Rust core or the engine. An adapter may add a friendly early error,
but no control's only implementation lives in PHP, Go, or an adapter crate. If a control were
adapter-side, three adapters would mean three places to forget it.

## Threat model

Who the attacker is, in order of likelihood:

1. **A web request that reaches `track()` or a report call** with attacker-controlled property
   values, filter values, event names, or a crafted report name.
2. **An application developer** who writes a report class, possibly carelessly. They are
   semi-trusted: they can choose fields and sources, but must not be able to read arbitrary
   files, run SQL, or exhaust the host.
3. **A local user on the same host** probing the daemon socket, the storage directory, or an
   exported file.
4. **A malicious or corrupt log file / event file** — the primary fuzzing target.
5. **The network**, only during binary download.

Explicitly out of scope: a compromised app-user account (it already owns the data), and
side-channel timing on aggregate results.

## 1. No arbitrary SQL or expressions

The spec is a closed schema. There is no field in it that accepts an expression, a predicate, a
format string, a template, a regex, or a callback. Verified twice:

- **JSON Schema** (`spec/v1/astrolab-spec-1.0.json`): every object is
  `additionalProperties: false`; every operator, function, bucket and format is an `enum` or
  `const`.
- **Rust**: the same shapes as `#[serde(deny_unknown_fields)]` enums and structs. Unknown
  variants fail deserialisation; they are not skipped.

Max spec size is **256 KiB**, checked on the raw bytes *before* parsing. A larger spec is
rejected without being deserialised, so a parse bomb never gets a parser.

Filter depth is bounded at **4** and the bound is enforced in *both* validators, not in one
that the other trusts. The JSON Schema achieves this by unrolling the recursion into
`filter_d1..filter_d4` rather than using an unbounded `$ref` cycle. A schema-valid filter has at
most 512 leaves by construction; Rust enforces the 512-leaf cap independently because the
Laravel Rust adapter calls the core in-process and may bypass JSON Schema validation entirely.

Projected arithmetic is deliberately absent. `errorRate()` is **not** a division in the spec;
the engine returns a total and an error count and the adapter divides. Adding expression
support later would reopen exactly the hole this design closes, so it is a MAJOR spec change
requiring explicit sign-off, not a feature request.

## 2. Field names and property allowlists

Every identifier in a spec must match:

```
^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$
```

No spaces, quotes, semicolons, parentheses, operators, hyphens, or wildcards can appear. A name
like `amount; DROP TABLE users--` fails at the schema layer before any planner sees it. Negative
fixtures for exactly this are in `spec/v1/examples/invalid/`.

The regex is necessary but not sufficient — it stops injection, not over-reach. So config may
also carry a per-source **allowlist of queryable properties**:

```php
'sources' => [
    'events' => [
        'queryable' => ['city', 'country', 'plan', 'amount', 'user_id'],   // null = allow any
    ],
],
```

When set, a field outside it returns `field_not_allowed` naming the field (safe: the caller
supplied it) and **not** the allowlist contents (which would be an information leak about the
schema). Dotted names are checked against the allowlist by full path, so allowing `props.city`
does not allow `props.card.number`.

## 3. Callers never pass paths

Sources are **named** in config. A spec carries `{"kind":"logs","name":"nginx"}`; config maps
`nginx` to a base directory, a parser, and a glob. Resolution:

1. Look up the name in config. An unknown name is `source_unknown`. No fallback, no guessing.
2. Join the configured base dir with the discovered file name.
3. Canonicalise the result with full symlink resolution.
4. Assert the canonical path is a **prefix-match on a path-component boundary** of the
   canonical base dir. `"/var/log/nginx-evil"` must not pass a check against
   `"/var/log/nginx"`, which a naive `starts_with` would allow.
5. Re-check after opening, by comparing the opened file descriptor's device and inode to the
   stat of the path that was checked, so a symlink swapped between check and open (TOCTOU)
   is caught rather than followed.

Step 5 matters because steps 3–4 alone are a classic check-then-open race. **But an inode
recheck is an identity check, not a provenance check**, and the review was right that it does not
by itself exclude a hard link into the base dir or a bind mount of an outside directory. Those
need privileges the remote attacker in this threat model does not have, so they are documented
limits of the containment model rather than claimed defences. Where the platform offers it,
`openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)` is used, which enforces containment in the
kernel and removes the race entirely; the userspace path above is the portable fallback.

**All symlinks are refused, including one that points back inside the base directory.** An earlier
draft's steps 3-4 implied an in-base symlink was acceptable while also mandating
`RESOLVE_NO_SYMLINKS`, which cannot both be true. Refusing every symlink makes behaviour identical
with and without the kernel primitive, which is the only way the fallback path is equivalent. A
symlink whose canonical target lies outside is reported as an out-of-base refusal; any other
symlink as a symlink refusal.

Crucially, the identity saved for comparison is the one captured **before** the open, not a fresh
stat of the same pathname afterwards — a fresh stat would observe the attacker's substituted
object and agree with itself.

### Accepted limitations of the containment model

Owner-accepted on 2026-12-04. These are stated so nobody later mistakes them for defended cases.

**Hard links and bind mounts are not defended.** A hard link created inside a configured base
directory, or a bind mount of an outside directory onto a path inside it, is **indistinguishable
from a legitimate file** by every check here: it canonicalises inside the base, it is a regular
file, and its `(dev, ino)` identity is stable, so the pre-open identity compare passes. Both
require privileges the remote attacker in this threat model does not have — hard-link creation
needs write access to the directory, and `mount` needs `CAP_SYS_ADMIN` or a user namespace — so
they are an escalation path for a *local* actor, not a remote one.

The mitigation is ownership and permissions, not detection:

- The storage and log base directories must be **owned by the app user**, with **no write access
  for other users** (`0750` directories, as `[storage]` already specifies). A user who cannot
  write to the directory cannot plant a hard link in it.
- `astrolab:doctor` **warns** when a base directory has unsafe ownership or permissions — not
  owned by the running user, or group/other-writable — and when it finds a file whose **link
  count is greater than 1**. A link count above 1 is not proof of an attack (backup tools and
  some log rotators create links legitimately), which is why it is a warning naming the file
  rather than a hard failure that would make `doctor` unusable on a normal system.

**The non-`openat2` fallback is exercised only through a test seam in v1.** Where `openat2` is
unavailable — Linux older than 5.6, or a seccomp filter returning `ENOSYS`/`EPERM` — the open
falls back to `openat(dirfd, name, O_NOFOLLOW)` plus the identity compare. For a
single-path-component name that is equivalent in effect, but it is **not** a kernel containment
primitive, and the project has never run it on a genuinely old kernel: coverage comes from a
`#[doc(hidden)]` seam that forces the fallback on a modern kernel, which can only ever weaken
containment, never strengthen it. `SourceDir::containment()` reports which mechanism is actually
in force at runtime, so an operator is never guessing. A CI job on an old-kernel image is on the
v2 list.

Also not defended, and previously noted: `(dev, ino)` can be reused after deletion, so the
identity check detects a swap rather than proving provenance; the operator's configured
`base_dir` is trusted; and a `SourceDir` handle goes stale if the directory it opened is replaced
afterwards.

### Exports

`output.filename` is schema-constrained to a single path component with no separators and no
`..`, then resolved **relative to a directory file descriptor** for the export dir, opened once
with `O_DIRECTORY | O_NOFOLLOW` and held. This is what defeats a swapped *parent* component:
`O_NOFOLLOW` on the final component does nothing if `exports/` itself became a symlink between
the check and the create, so the final component is never resolved through a fresh pathname walk.

Both branches are specified, because the earlier "`O_NOFOLLOW | O_EXCL` unless `overwrite` was
requested" left the overwrite case undefined — and if it dropped both flags it would follow a
symlink at the target and truncate whatever it pointed at:

- **`overwrite: false`** — `openat(dirfd, name, O_CREAT|O_EXCL|O_NOFOLLOW|O_WRONLY, 0640)`.
- **`overwrite: true`** — write to a temp name in the same directory with the same flags, then
  `renameat` over the target. **In-place truncation never happens**, so a symlink at the target
  is replaced rather than followed. This also makes an export atomic: a reader sees the old file
  or the complete new one.

Exports are also **published atomically on success only.** A partial export is never visible: if
a limit trips midway, the temp file is unlinked and nothing is renamed into place. The earlier
design would have left a truncated CSV containing the rows written before the error.

## 4. Database access

Optional `sqlx` cargo feature. When enabled:

- Credentials come from config and must be **read-only**. `astrolab:doctor` checks this by
  querying the server's own grant tables — `information_schema.table_privileges` /
  `has_table_privilege()` — for INSERT/UPDATE/DELETE/DDL on the configured tables, and **fails**
  (not warns) if any is present.

  **Correction (Phase 1 review).** The earlier design probed by attempting a scratch write inside
  a rolled-back transaction. That was weaker than advertised in two ways the review named: a role
  can hold `UPDATE` on `orders` while lacking rights to create the scratch object, so the probe
  passes while the role is writable; and "always rolls back" is not generally true — MySQL DDL
  implicitly commits, so the probe itself could have been a write. Grant inspection answers the
  actual question and mutates nothing.
- Enforcement does not rest on the check: the session additionally sets a read-only transaction
  characteristic (`SET TRANSACTION READ ONLY` / `default_transaction_read_only`), so a write is
  refused by the server even if a grant was missed.
- Only connections, tables and columns named in config are reachable; the spec's `table` is used
  to *select* a pre-registered statement, never to build one.
- Every value is a bound parameter. No identifier is ever interpolated; identifiers come from
  the config allowlist and are quoted by the driver's own identifier quoting.
- Reads are chunked with a keyset cursor and a `LIMIT` per chunk, so a large table streams
  rather than materialising.
- A statement timeout is set on the session, so a slow query is cut server-side as well as by
  the engine's own timeout.

## 5. Resource limits

Six limits, all configured with defaults, all clamped: **a caller may only lower a limit, never
raise one above the configured maximum.** The effective value after clamping is reported in
`meta.effective_limits` so a caller learns its request was narrowed rather than silently
receiving a different answer.

| Limit | Default | Enforcement | On breach |
| --- | --- | --- | --- |
| `timeout_ms` | 5 000 | Watchdog + cancellation token polled by the streaming loop | `timeout` |
| `max_memory_mb` | 1 024 | Polars streaming budget + allocator accounting checked per batch | `limit_exceeded` |
| `max_rows_scanned` | 50 000 000 | Counter incremented per batch, checked before the next batch | `limit_exceeded` |
| `max_result_rows` | 10 000 | Checked as rows are emitted | `limit_exceeded` |
| `max_group_cardinality` | 100 000 | Group-key count checked during aggregation, not after | `limit_exceeded` |
| `max_concurrent_queries` | 4 | Semaphore acquired before planning, with a bounded acquire timeout | `too_busy` |
| `max_record_bytes` | 1 MiB | Checked by the reader per record, before allocation | skipped, counted |
| `max_distinct_states` | 10 M | Checked as distinct/identity/window state grows | `limit_exceeded` |
| `max_partitions_scanned` | 5 000 | Checked during planning, before any row is read | `limit_exceeded` |

A `quantile` keeps every sample it reads. A sample is not a state: it is 8 bytes, charged to
`max_memory_mb` as the list that holds them grows.

The last three exist because the first six bound **syntax and output**, not accumulated state or
planning work. The review built a 250 KB spec capped to one output row that would still
accumulate ~800 M distinct-count entries, and an all-time `bucket: minute` spec that plans ~3.65 M
partitions before reading a row. Output caps cannot see either.

Concurrency also needs stating honestly: the semaphore lives in the **engine**, so the in-process
Laravel Rust path and N separate CLI-fallback processes each bypass it. The core therefore carries
its own process-local permit count, and `max_concurrent_queries x max_memory_mb` must be sized
against real host RAM — four queries at a 1 GiB budget admit 4 GiB on a 2 GiB benchmark host.

Three properties are non-negotiable and each gets a test that proves it:

- **A breach returns a typed error, never an OOM, panic, or hang.** The cardinality check runs
  *during* aggregation because checking after the fact means the memory was already spent.
- **The error names the limit and its value** — actionable without exposing data.
- **Breaching is not partial success.** No rows are returned alongside a limit error, because a
  caller that treats a short result as complete produces a wrong dashboard silently.

### The in-process caveat (Laravel Rust)

The Laravel Rust adapter links the core in-process, by requirement. Two limits are therefore
weaker there, and the project states this rather than claiming parity:

- `timeout_ms` is **cooperative**. It cancels at batch boundaries. A pathological single batch
  can overrun it. Mitigated by a bounded batch size, so the overrun is bounded too.
- `max_memory_mb` is **advisory**. There is no OS ceiling on a thread inside the host process;
  exceeding it aborts the query at the next batch check, but a single batch's peak is not
  prevented.

On every transport, `max_memory_mb` counts what the core reserves, not the process's resident size:
decoding one full compacted part with many properties per event grew the process by about 222 MiB
while 174 MiB was reserved. Leave headroom in a container.

Operators needing hard enforcement run the daemon and point the Rust adapter at it via the same
socket client the PHP and Go adapters use — supported, and documented as the hard-limit
deployment. This is an honest trade of the brief's "no subprocess, no socket" requirement
against the brief's "never an OOM or hang" requirement; the default honours the former and the
option honours the latter.

## 6. No shell strings

PHP uses `proc_open` with an **array** `['/path/astrolab', 'query', '--format', 'json']`; Go uses
`exec.Command(bin, args...)`. Neither ever builds a command string, and neither passes the spec
on the command line — the spec goes over **stdin**, so it cannot appear in `ps`, a shell history,
or an audit log. `shell_exec`, `system`, `passthru`, `popen`, and `sh -c` appear nowhere; CI
greps for them and fails the build on a hit.

## 7. File permissions and placement

| Path | Mode | Notes |
| --- | --- | --- |
| `storage/app/astrolab/` (Laravel PHP), `storage/astrolab/` | 0750 | `storage.root`. Must resolve outside any web-served root; `doctor` fails if it is reachable under `public/` |
| `storage/astrolab/`, `bin/`, `astrolab.toml` (Laravel PHP) | 0755, 0644 | The engine and its settings, no data and no secret. The website may be another user than the installer: it reads and runs them and cannot change them |
| `events/**`, `rollups/**` under `storage.root` | 0640 | Written with an explicit `umask`, not inherited |
| `exports/**` under `storage.root` | 0640 | Created `O_NOFOLLOW O_EXCL` |
| `astrolab.sock` | 0600 | Owned by the app user; mode set via `umask` *before* `bind()`, since `chmod` after `bind` leaves a race window |

The socket mode is applied before `bind` deliberately: setting it afterwards leaves a window in
which the socket exists at a permissive mode. The socket is created by the **engine**, a dedicated
process, so a scoped `umask` is safe there.

**Files and directories use an explicit mode plus `chmod`, NOT `umask`.** `umask(2)` is
process-global: an in-process library (the Laravel Rust adapter links the core directly) must not
mutate its host's umask, even transiently, because a concurrent thread's unrelated file creation
would inherit it. Explicit mode plus `chmod` is independent of the inherited umask, and a test
asserts the resulting modes under `umask 077`.

## 8. Binary distribution

- Binaries come from `https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases`. Nothing downloads them at run
  time. `install.sh`, run by a person, downloads the engine and `SHA256SUMS` over HTTPS, makes the
  file executable only if it matches, and records its SHA256 in `.env`; or a person does the same by
  hand. `install.sh` itself comes over HTTPS and is trusted like the release page it comes from.
- **Never auto-updates.** A version mismatch is reported by `astrolab:doctor` as a finding with
  the command to run; it is not resolved silently.
- `engine.sha256` is checked by install and doctor. It proves that the file is the one you
  recorded, not who built it. Unset means unverified.
- No signature is checked by any part of Astrolab. A release may carry a cosign signature, which a
  person checks by hand (`docs/RELEASING.md`): keyless through GitHub Actions (decision D4), or,
  while Actions is unavailable, with a key the owner holds, or none. A `SHA256SUMS` file alone
  does not protect against someone who can replace files on the release page.

## 9. Privacy at ingest

Applied in `track()`'s path **before** anything is written to disk, so raw PII never lands:

- **IP**: `redact` (drop), `truncate` (zero the last octet / last 80 bits), or `hash`
  (HMAC-SHA256 with a per-install key, not a bare hash — a bare hash of an IPv4 address is
  trivially reversible by enumerating all 4 billion). The key must be **≥ 32 random bytes**;
  `doctor` fails on a shorter or absent key rather than falling back to an unkeyed hash.

  **Limit worth stating plainly (Phase 1 review).** HMAC with a strong secret defeats *offline*
  enumeration even for low-cardinality inputs, but it does not defeat an **oracle**: anyone who
  can both call `track()` with a chosen IP and read the resulting group key in a report can build
  a lookup table without ever learning the key. Mitigation is to deny that pairing, not to change
  the hash — hashed identifier fields are excluded from `group_by` output unless
  `privacy.allow_hashed_grouping` is explicitly enabled, and that flag is documented as
  re-enabling this attack for anyone who can reach both surfaces. Truncation is the safer default
  where grouping is needed.
- **Email / phone**: detected by pattern in string property values, then dropped or HMAC'd.
- **Property allowlist** per event name; non-allowlisted properties are dropped and counted in
  `meta.warnings`, not silently discarded.
- **Max 64 properties per event**, **max 1 KiB per value**, **max 8 KiB per event**. Exceeding
  truncates and records a warning; `track()` never throws into a web request over a property
  size, because an analytics call must not be able to break checkout.

## 10. HTTP routes

Laravel Go has the dashboard of Laravel PHP, described below, with these differences. Anywhere but
`APP_ENV=local` it answers 403 until the application sets `Settings.Dashboard.Authorize`, usually to
a policy of its own; an error or a panic there refuses. The environment must be exactly `local`.
The variables that switch it off are the same.

Laravel Rust has the dashboard described below for PHP, with these differences. Outside
`APP_ENV=local` every route answers 403 until the application gives the provider a policy method with
`with_gate`; only `local`, spelled exactly so, is open. The core runs inside the application, so
reading the logs is done with the application's own rights. `APP_DEBUG` decides whether a problem's
own message is shown, and pages are written with every value escaped.

Laravel PHP has a dashboard at `/astrolab`, on by default and closed by default. With
`APP_ENV=local` it is open, as Telescope and Horizon are; in every other environment each of its routes,
its CSS and JavaScript included, asks the `viewAstrolab` gate and answers 403 until the application
defines it (`app/Providers/AstrolabServiceProvider.php`, written by `astrolab:install` with an empty
list). `ASTROLAB_DASHBOARD_ENABLED=false` removes the routes. So a server must not run with
`APP_ENV=local`.

It only reads: every route is a GET, and nothing in it changes data. A visitor chooses a report by its
name, a time range from four and an event name of the form `track()` accepts; never a field or a query.
Values from events and logs are escaped, engine details are shown only with `APP_DEBUG=true`, and no file
is loaded from another server. There is no token-in-query-string mode.

The log pages show what the log files hold to whoever passes the gate; `ASTROLAB_LOGS_ENABLED=false`
removes them. There a visitor also chooses a declared log source and filters of fixed kinds: a time,
levels, a status class, a part of a URL path, a client address, a duration and a search text. No file path: an entry is
named by an id the engine made, which it looks up only among the source's own files. The engine reads,
masks and pages ([`log-entries.md`](log-entries.md)). Masking is pattern matching and does not recognise
every secret, so treat access to these pages as access to the logs.

## 11. Error messages

A single `Error` type with a **stable machine code** and a message built only from safe
components: source name, limit name, limit value, field name, spec path. Never: an absolute
path, a credential, a connection string, a row value, or a stack trace.

Paths are **not reported to callers at all**. An error names the source and a closed reason —
`nginx` plus `outside_base` — and the filename goes to the engine's operator log only (A22).

An earlier design reported `nginx:access.log.3` on the grounds that a base-relative name is
harmless. The secret-leak suite disproved that: a filename is filesystem-derived data the caller
never supplied and cannot act on, so echoing it discloses whatever happens to be on disk.
`SafeName` restricts the rendered form to `[A-Za-z0-9._-]` and replaces every other byte with `?`,
which does stop terminal-escape injection — but sanitising for printability is not the same as not
disclosing, since a secret made of allowlisted characters passes straight through.

**Correction (Phase 1 review).** An earlier draft claimed that because no error variant can hold
a `PathBuf`, a leak would be a compile error. **That claim was false** and is withdrawn: a
`String` holds `/srv/app/.env` or `postgres://user:pw@host/db` perfectly well, a custom
`std::io::Error` can carry either, a config-derived source label can contain arbitrary text, and
a panic bypasses the error renderer entirely. Excluding one type proves nothing.

What actually enforces this, replacing the false claim:

1. **No free-form string is ever interpolated into an error from an untrusted or
   filesystem-derived source.** Variants carry typed fields only — a source name (validated
   against the config key set, so it is one of a known finite set), a limit name (a `&'static
   str`), a field name (an already-validated `Ident`), a spec path. There is no
   `Error::Other(String)` and no `#[from] std::io::Error`.
2. **IO errors are mapped, not wrapped.** `std::io::Error` is converted to a small enum of kinds
   (`not_found`, `permission_denied`, `unexpected_eof`, …) plus a source name. The original is
   dropped before it can reach `Display`, because its own `Display` includes the OS path.
3. **Panics are caught at the boundary** (`catch_unwind` in the engine, and at the in-process
   entry point) and reported as `internal_error` with no payload. The panic message goes to the
   operator's log, never to a caller.
4. **Tests, not claims.** Every variant is constructed and asserted to contain no `/`-prefixed
   path and none of a set of sentinel secrets (a fake DSN, a fake key, `/etc/shadow`, the
   storage root). The earlier single test checked only the storage root and would have passed
   while leaking a database password.

## 12. Fuzzing and CI gates

`cargo-fuzz` targets: the nginx access-log and error-log parsers, the Laravel log parser, the JSON-lines log parser, the
NDJSON event reader, and the spec deserialiser. Invariants:

- **No panic on any input.** A parser that panics on a corrupt log line is a denial of service
  on the whole report.
- Malformed input increments `skipped_lines` and continues; it never aborts a report and never
  silently produces a row.
- The spec deserialiser never accepts a document the JSON Schema rejects. This is checked by a
  differential fuzz target that runs both validators on the same bytes and fails on
  disagreement — which is the mechanical enforcement of Constitution Principle II.

Blocking CI gates: `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo fmt
--check`, `cargo audit`, `cargo deny check`, `composer audit`, Pest, `govulncheck`, `go vet`,
`go test`, the conformance suite on all three adapters, the fuzz corpus for a fixed short run,
and the no-shell-string grep.

## Attack-refused test matrix

Each row is a test that must exist and must assert refusal. "Security by review" is not
accepted for any of these.

| Attack | Expected |
| --- | --- |
| `../../etc/passwd` as an export filename | rejected at schema |
| field name `amount; DROP TABLE users--` | rejected at schema |
| symlink inside a log dir pointing at `/etc/shadow` | `source_unknown` / containment error |
| symlink swapped between canonicalise and open | containment error (dev+inode recheck) |
| unknown top-level spec property | `spec_invalid` |
| 1 MiB spec document | rejected on size, unparsed |
| filter nested 5 deep | rejected at schema *and* in Rust |
| group-by on a 10 M-cardinality field | `limit_exceeded`, no OOM |
| 64 concurrent queries at `max_concurrent_queries: 4` | `too_busy`, no thundering herd |
| corrupt UTF-8 mid-log-file | `skipped_lines` increments, report completes |
| `track()` with 10 000 properties | truncated to 64, warning, no throw |
| unknown `protocol_version` on the socket | `protocol_version_unsupported`, connection closed |
| non-app-user connecting to the socket | refused by 0600 mode |
| tampered release binary | SHA256 differs from `engine.sha256`: install and doctor fail |
