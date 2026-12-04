# Negative examples

Every file here MUST be rejected by `spec/v1/astrolab-spec-1.0.json`. The base document
for each is `../daily-revenue.json`, altered in exactly one way.
Rust must reject the same set; these are also the seed
corpus for the cross-implementation conformance suite.

- `unknown-field.json` - top-level `additionalProperties: false`: unknown property `debug`.
- `bad-field-name.json` - identifier pattern `^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$`: `group_by[0].field` is `ci ty'` (space and quote).
- `sql-injection-attempt.json` - identifier pattern: `select[0].field` is `amount; DROP TABLE users--` (`;`, spaces, `-`).
- `path-traversal-filename.json` - `output.filename` pattern `^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$` and the `not: {pattern: "\\.\\."}` guard: `../../etc/passwd`.
- `wrong-spec-version.json` - `spec_version` is `const "1.0"`: `2.0` is rejected.
- `filter-too-deep.json` - filter unrolled depth limit: four nested `all` nodes around one leaf. The schema accepts at most three boolean nodes above a leaf (four levels counting the leaf).
- `missing-required.json` - root `required` includes `time`; the document has none.
- `quantile-out-of-range.json` - quantile `q` has `exclusiveMaximum: 1`: `q: 1` is rejected (use `max`).

Validator reasons (from `jsonschema` 2020-12, deepest branch of each `oneOf`):

| file | reason |
| --- | --- |
| unknown-field | Additional properties are not allowed ('debug' was unexpected) |
| bad-field-name | "ci ty'" does not match '^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$' |
| sql-injection-attempt | 'amount; DROP TABLE users--' does not match '^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$' |
| path-traversal-filename | '../../etc/passwd' does not match '^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$' (and fails the `..` guard) |
| wrong-spec-version | '1.0' was expected |
| filter-too-deep | query.filter: Additional properties are not allowed ('all' was unexpected) at the deepest allowed level |
| missing-required | 'time' is a required property |
| quantile-out-of-range | 1 is greater than or equal to the maximum of 1 |
