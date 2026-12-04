# JSON wire profile: documents every adapter must refuse

One rejected document per row of the table in `spec/v1/semantics.md` section 14 (rows that list
several constructs have one document per construct). Each file is a complete spec that is valid
apart from the single construct named in its file name; several of them are accepted by a lenient
JSON Schema validator or by a permissive decoder, which is exactly why they are here.

An engine or adapter is conformant when it **refuses every file in this directory** with
`spec_invalid`. The Rust core reports the `details.reason` listed below; adapters need only the
`spec_invalid` code, but a reason that names the construct is what makes the failure debuggable.

These files are not named `spec.json` and have no `expected.json`: there is no result to compare.
They are deliberately **not** run through `check-jsonschema` (several are not JSON at all).

| File | Section 14 row | Rust `details.reason` |
| --- | --- | --- |
| `duplicate-key-spec-version.json` | Duplicate object keys (the example from the table) | `json_duplicate_key` |
| `duplicate-key-nested.json` | Duplicate object keys, in a nested object | `json_duplicate_key` |
| `duplicate-key-escaped.json` | Duplicate object keys, one spelled with a `\u` escape | `json_duplicate_key` |
| `integer-valued-float-max-rows-scanned.json` | Integer-valued floats where an integer is required (`1.0`) | `json_integer_float` |
| `integer-valued-float-exponent.json` | Same, exponent form (`1e3`) | `json_integer_float` |
| `integer-valued-float-retention-offsets.json` | Same, inside an array of integers | `json_integer_float` |
| `non-finite-positive-1e400.json` | Non-finite literals (`1e400`) | `json_non_finite_number` |
| `non-finite-negative-1e400.json` | Non-finite literals (`-1e400`) | `json_non_finite_number` |
| `bare-nan.json` | `NaN` bare word | `json_non_json_literal` |
| `bare-infinity.json` | `Infinity` bare word | `json_non_json_literal` |
| `bare-negative-infinity.json` | `-Infinity` bare word | `json_non_json_literal` |
| `lone-surrogate-high.json` | Lone surrogates (`"\ud800"`) | `json_lone_surrogate` |
| `lone-surrogate-low.json` | Lone surrogates (`"\udc00"`) | `json_lone_surrogate` |
| `lone-surrogate-high-then-ascii.json` | Lone surrogates (high not followed by a low) | `json_lone_surrogate` |
| `invalid-utf8.json` | Malformed UTF-8 (a raw `0xFF` byte inside a string) | `json_invalid_utf8` |
| `integer-above-i64.json` | Integers outside i64 (`2^63`) | `json_integer_out_of_i64` |
| `integer-below-i64.json` | Integers outside i64 (`-2^63 - 1`) | `json_integer_out_of_i64` |
| `integer-above-2-53-within-i64.json` | Integers outside +-2^53 in a non-money field (`2^53 + 1`) | `json_integer_beyond_2_53` |
| `integer-below-negative-2-53-within-i64.json` | Same (`-2^53 - 1`) | `json_integer_beyond_2_53` |
| `leading-zero.json` | Leading zeros (`007`) | `json_number_syntax` |
| `plus-sign.json` | `+` signs (`+5`) | `json_number_syntax` |
| `hex.json` | Hex (`0x1F`) | `json_number_syntax` |
| `byte-order-mark.json` | Byte-order mark (`EF BB BF` before the document) | `json_byte_order_mark` |
| `trailing-content-second-document.json` | Trailing content after the document (a second document) | `json_trailing_content` |
| `trailing-content-text.json` | Trailing content after the document (text) | `json_trailing_content` |
| `comment-line.json` | Comments (`//`) | `json_comment` |
| `comment-block.json` | Comments (`/* */`) | `json_comment` |
| `trailing-comma-object.json` | Trailing commas, in an object | `json_trailing_comma` |
| `trailing-comma-array.json` | Trailing commas, in an array | `json_trailing_comma` |

The Rust core's test `wire_profile_every_json_profile_fixture_is_rejected_with_its_reason` (in `core/tests/wire_profile.rs`) reads
this directory, asserts every file in it is listed in the table above with the stated reason, and
asserts that no file is accepted. Adding a file without adding a row fails that test.

The boundary values that must still be **accepted** (`2^53`, `-2^53`, `1.5` as a threshold value,
`1` in an integer field) are asserted in the same test rather than shipped as fixtures, because an
accept-case needs an expected result and this directory has none.
