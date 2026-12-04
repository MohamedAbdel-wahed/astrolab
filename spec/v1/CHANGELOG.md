# Astrolab spec changelog

## 1.0 — unreleased draft

First version. Not yet frozen: until Phase 2 lands, 1.0 may change without a version bump.
Once the core is released, every change follows Constitution Principle II.

### Decided in Phase 1

- **Money is exact integer minor units (`i64`), not `f64`** — owner decision, 2026-12-04.
  Declared per field in config with a currency and scale; `sum`/`min`/`max` are exact with
  checked arithmetic; `avg`/`quantile` may return `f64`; the wire format is a JSON string.
  Rules: `spec/v1/semantics.md §11`. This replaced the original plan to defer decimal money,
  and it is a breaking change to the result envelope (money columns became strings) — made
  before 1.0 froze, so no version bump was required.

### Deferred to a future version, recorded so they are decisions and not oversights

- **Expressions / computed measures.** Deliberately absent, and adding them is a MAJOR change
  requiring explicit sign-off — it reopens the injection surface the closed schema exists to
  close. `errorRate()` is served by the per-measure filter plus adapter-side division instead.
- **`having` (post-aggregation filters).** The `threshold` kind covers the known use case.
- **Multi-source joins.** One source per spec. A join would require a join key allowlist and a
  cardinality model that v1.0 does not have.
- **Sub-second buckets.** Smallest bucket is `minute`.
