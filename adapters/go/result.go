package astrolab

import (
	"encoding/json"
	"fmt"
	"maps"
	"strconv"
	"strings"
)

// maxScale is the widest money scale the engine can declare: it is a u8 on the wire.
const maxScale = 255

// A ResultDecodeError is a result that was refused rather than coerced into something plausible.
type ResultDecodeError struct {
	// Message names the field or column at fault, and never quotes a cell value.
	Message string
}

func (e *ResultDecodeError) Error() string { return e.Message }

func decodeErrorf(format string, args ...any) *ResultDecodeError {
	return &ResultDecodeError{Message: fmt.Sprintf(format, args...)}
}

// A Column is one entry of `meta.columns`: the declared type that drives decoding (semantics §11).
type Column struct {
	// Name is the column's key in every row.
	Name string
	// Type is string, i64, f64, money, bool, timestamp or null.
	Type string
	// Currency is the currency code of a money column, and empty otherwise.
	Currency string
	// Scale is the number of decimal places in a money column's minor unit.
	Scale int
}

// FormatMinor renders integer minor units as a decimal string at this column's scale, without
// floats: 45075 at scale 2 is "450.75".
func (c Column) FormatMinor(minor int64) (string, error) {
	if c.Type != "money" || c.Scale < 0 || c.Scale > maxScale {
		return "", decodeErrorf("column %s is not a money column with a usable scale.", show(c.Name))
	}
	// The sign is handled as text: negating math.MinInt64 overflows.
	digits, negative := strings.CutPrefix(strconv.FormatInt(minor, 10), "-")
	sign := ""
	if negative {
		sign = "-"
	}
	if c.Scale == 0 {
		return sign + digits, nil
	}
	if pad := c.Scale + 1 - len(digits); pad > 0 {
		digits = strings.Repeat("0", pad) + digits
	}
	point := len(digits) - c.Scale
	return sign + digits[:point] + "." + digits[point:], nil
}

// A Row is one decoded result row. Each value is nil or, by the column's declared type: string
// (string, and timestamp as RFC 3339), int64 (i64, and money in minor units), float64 (f64) or
// bool.
type Row map[string]any

// A Window is the range the engine actually scanned. From is inclusive, To exclusive.
type Window struct {
	From, To string
}

// Meta is the typed result envelope metadata.
type Meta struct {
	Columns      []Column
	RowsScanned  int64
	SkippedLines int64
	DurationMs   int64
	CacheHit     bool
	// EffectiveWindow is nil when the engine reported none.
	EffectiveWindow *Window
	// EffectiveLimits is what the engine applied after clamping to config.
	EffectiveLimits     map[string]int64
	TzdataVersion       string
	SkippedNullIdentity int64
	Warnings            []string
	SpecVersion         string
	EngineVersion       string
	// PartitionsScanned is nil when the engine reported none: zero is a real answer.
	PartitionsScanned *int64
	// RollupUsed is empty for a raw scan.
	RollupUsed string
	Truncated  bool
	// Transport is how this answer arrived: "socket" or "cli".
	Transport string
	// FallbackReason is set when the daemon was abandoned for the CLI. It is also in Warnings.
	FallbackReason string
}

// A Result is a decoded `{rows, meta}` answer.
type Result struct {
	// Rows are decoded by declared column type.
	Rows []Row
	// RawRows are the rows as received: money as strings, numbers as json.Number.
	RawRows []map[string]any
	// Meta describes the columns and how the query ran.
	Meta Meta
}

// DecodeResult types a query response by its `meta.columns`, never by the shape of a value.
// Anything that does not match is a [*ResultDecodeError].
func DecodeResult(r *Response) (*Result, error) {
	if r == nil {
		return nil, decodeErrorf("there is no response to decode.")
	}
	rows, hasRows := r.Result["rows"].([]any)
	rawMeta, hasMeta := r.Result["meta"].(map[string]any)
	if !hasRows || !hasMeta {
		return nil, decodeErrorf("a result must contain a \"rows\" array and a \"meta\" object.")
	}

	meta, err := decodeMeta(rawMeta)
	if err != nil {
		return nil, err
	}
	meta.Transport = r.Transport
	if r.FallbackReason != "" {
		meta.FallbackReason = r.FallbackReason
		meta.Warnings = append(meta.Warnings, "transport_fallback: "+r.FallbackReason)
	}

	columns := make(map[string]Column, len(meta.Columns))
	for _, column := range meta.Columns {
		if _, duplicate := columns[column.Name]; duplicate {
			return nil, decodeErrorf("meta.columns declares %s twice.", show(column.Name))
		}
		columns[column.Name] = column
	}

	result := &Result{Rows: make([]Row, 0, len(rows)), RawRows: make([]map[string]any, 0, len(rows)), Meta: meta}
	for i, item := range rows {
		raw, isObject := item.(map[string]any)
		if !isObject {
			return nil, decodeErrorf("row %d is not an object.", i)
		}
		row := make(Row, len(raw))
		for name, value := range raw {
			column, declared := columns[name]
			if !declared {
				return nil, decodeErrorf("row %d has column %s that meta.columns does not declare.", i, show(name))
			}
			if row[name], err = decodeCell(column, value); err != nil {
				return nil, err
			}
		}
		// Every key is declared, so a shorter row is missing a column.
		if len(row) != len(columns) {
			return nil, decodeErrorf("row %d is missing a declared column.", i)
		}
		result.Rows = append(result.Rows, row)
		result.RawRows = append(result.RawRows, raw)
	}
	return result, nil
}

func decodeCell(column Column, value any) (any, error) {
	if value == nil {
		return nil, nil // an empty sum is null (D2), and a null group key is a real group.
	}

	switch column.Type {
	case "string", "timestamp":
		if s, ok := value.(string); ok {
			return s, nil
		}
	case "bool":
		if b, ok := value.(bool); ok {
			return b, nil
		}
	case "i64":
		if n, ok := integer(value); ok {
			return n, nil
		}
	case "f64":
		if n, ok := value.(json.Number); ok {
			if f, err := n.Float64(); err == nil {
				return f, nil
			}
		}
	case "money":
		// Money is a string of integer minor units. Only the canonical form is accepted, which
		// also refuses "+1", "01" and "-0"; a bare number may already have been rounded.
		if s, ok := value.(string); ok {
			if n, err := strconv.ParseInt(s, 10, 64); err == nil && strconv.FormatInt(n, 10) == s {
				return n, nil
			}
		}
	}
	return nil, decodeErrorf("column %s is declared %s but the value is not.", show(column.Name), column.Type)
}

// integer reads a JSON number with no fraction or exponent that fits int64.
func integer(value any) (int64, bool) {
	n, ok := value.(json.Number)
	if !ok {
		return 0, false
	}
	i, err := strconv.ParseInt(string(n), 10, 64)
	return i, err == nil
}

func decodeColumn(value any) (Column, error) {
	raw, _ := value.(map[string]any)
	name, hasName := raw["name"].(string)
	kind, hasKind := raw["type"].(string)
	if !hasName || !hasKind {
		return Column{}, decodeErrorf("meta.columns entries need a string \"name\" and \"type\".")
	}
	column := Column{Name: name, Type: kind}

	switch kind {
	case "string", "i64", "f64", "bool", "timestamp", "null":
	case "money":
		currency, _ := raw["currency"].(string)
		scale, isInteger := integer(raw["scale"])
		if currency == "" || !isInteger || scale < 0 || scale > maxScale {
			return Column{}, decodeErrorf("money column %s must declare a currency and a scale from 0 to %d.", show(name), maxScale)
		}
		column.Currency, column.Scale = currency, int(scale)
	default:
		// A future type must not be mangled by an old adapter.
		return Column{}, decodeErrorf("unknown column type %s for column %s; upgrade the adapter.", show(kind), show(name))
	}
	return column, nil
}

// metaReader reads typed fields, keeping the first failure. An absent or null field reads as
// the zero value unless it is required.
type metaReader struct {
	raw map[string]any
	err error
}

func (m *metaReader) fail(key, want string) {
	if m.err == nil {
		m.err = decodeErrorf("result meta.%s must be %s.", key, want)
	}
}

func optional[T any](m *metaReader, key, want string) T {
	value, ok := m.raw[key].(T)
	if !ok && m.raw[key] != nil {
		m.fail(key, want)
	}
	return value
}

func (m *metaReader) integer(key string, required bool) int64 {
	n, ok := integer(m.raw[key])
	if !ok && (required || m.raw[key] != nil) {
		m.fail(key, "an integer")
	}
	return n
}

func decodeMeta(raw map[string]any) (Meta, error) {
	rawColumns, ok := raw["columns"].([]any)
	if !ok {
		return Meta{}, decodeErrorf("result meta has no \"columns\"; refusing to guess column types.")
	}
	columns := make([]Column, 0, len(rawColumns))
	for _, item := range rawColumns {
		column, err := decodeColumn(item)
		if err != nil {
			return Meta{}, err
		}
		columns = append(columns, column)
	}

	m := &metaReader{raw: raw}
	meta := Meta{
		Columns:             columns,
		RowsScanned:         m.integer("rows_scanned", true),
		SkippedLines:        m.integer("skipped_lines", true),
		DurationMs:          m.integer("duration_ms", true),
		CacheHit:            optional[bool](m, "cache_hit", "a boolean"),
		TzdataVersion:       optional[string](m, "tzdata_version", "a string"),
		SkippedNullIdentity: m.integer("skipped_null_identity", false),
		SpecVersion:         optional[string](m, "spec_version", "a string"),
		EngineVersion:       optional[string](m, "engine_version", "a string"),
		RollupUsed:          optional[string](m, "rollup_used", "a string"),
		Truncated:           optional[bool](m, "truncated", "a boolean"),
	}

	if raw["partitions_scanned"] != nil {
		n := m.integer("partitions_scanned", false)
		meta.PartitionsScanned = &n
	}
	if window := optional[map[string]any](m, "effective_window", "an object"); window != nil {
		from, hasFrom := window["from"].(string)
		to, hasTo := window["to"].(string)
		if !hasFrom || !hasTo {
			m.fail("effective_window", "an object with string \"from\" and \"to\"")
		}
		meta.EffectiveWindow = &Window{From: from, To: to}
	}
	if limits := optional[map[string]any](m, "effective_limits", "an object"); limits != nil {
		meta.EffectiveLimits = make(map[string]int64, len(limits))
		for name, value := range limits {
			n, isInteger := integer(value)
			if !isInteger {
				m.fail("effective_limits", "an object of integers")
			}
			meta.EffectiveLimits[name] = n
		}
	}
	for _, item := range optional[[]any](m, "warnings", "an array") {
		warning, isString := item.(string)
		if !isString {
			m.fail("warnings", "an array of strings")
		}
		meta.Warnings = append(meta.Warnings, warning)
	}

	return meta, m.err
}

// WithRatio returns a copy of the rows with `as` = numerator / denominator. The spec has no
// arithmetic by design, so the division is here. A zero, null or non-numeric operand gives nil.
// The result's own rows are not changed.
func (r *Result) WithRatio(numerator, denominator, as string) []Row {
	out := make([]Row, len(r.Rows))
	for i, row := range r.Rows {
		copied := make(Row, len(row)+1)
		maps.Copy(copied, row)
		copied[as] = nil
		n, hasN := number(row[numerator])
		d, hasD := number(row[denominator])
		if hasN && hasD && d != 0 {
			copied[as] = n / d
		}
		out[i] = copied
	}
	return out
}

// WithErrorRate adds `error_rate` = `errors` / `requests`.
func (r *Result) WithErrorRate() []Row {
	return r.WithRatio("errors", "requests", "error_rate")
}

func number(value any) (float64, bool) {
	switch v := value.(type) {
	case int64:
		return float64(v), true
	case float64:
		return v, true
	}
	return 0, false
}
