package astrolab_test

import (
	"encoding/json"
	"errors"
	"math"
	"reflect"
	"strings"
	"testing"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// 2^53 + 1 is the first integer a float64 cannot hold.
const beyondFloat = "9007199254740993"

func TestParseEnvelopeKeepsLargeIntegersExact(t *testing.T) {
	result, err := astrolab.ParseEnvelope([]byte(`{"ok":true,"id":"a","result":{"n":`+beyondFloat+`}}`), "a")
	if err != nil {
		t.Fatalf("ParseEnvelope: %v", err)
	}
	if result["n"] != json.Number(beyondFloat) {
		t.Errorf("n = %#v, want json.Number(%s)", result["n"], beyondFloat)
	}
}

func TestParseEnvelopeKeepsLargeIntegersInErrorDetails(t *testing.T) {
	_, err := astrolab.ParseEnvelope([]byte(`{"ok":false,"id":"a","error":{"code":"limit_exceeded","details":{"value":`+beyondFloat+`}}}`), "a")
	var engineErr *astrolab.EngineError
	if !errors.As(err, &engineErr) {
		t.Fatalf("err = %#v, want *EngineError", err)
	}
	if engineErr.Details["value"] != json.Number(beyondFloat) {
		t.Errorf("value = %#v", engineErr.Details["value"])
	}
}

func TestParseEnvelopeRefusesTrailingContent(t *testing.T) {
	for _, trailing := range []string{`{}`, `x`, `}`, `1`} {
		_, err := astrolab.ParseEnvelope([]byte(`{"ok":true,"id":"a","result":{}}`+trailing), "a")
		var protocol *astrolab.ProtocolError
		if !errors.As(err, &protocol) {
			t.Errorf("trailing %q: err = %#v, want *ProtocolError", trailing, err)
		}
	}
	if _, err := astrolab.ParseEnvelope([]byte("{\"ok\":true,\"id\":\"a\",\"result\":{}} \n\t"), "a"); err != nil {
		t.Errorf("trailing whitespace: %v", err)
	}
}

func TestCLIKeepsLargeIntegersExactAndRefusesTrailingContent(t *testing.T) {
	binary, _ := fakeBinary(t)

	t.Setenv("ASTROLAB_FAKE_ENGINE_OUTPUT", `{"rows":[],"meta":{},"n":`+beyondFloat+`}`)
	response, err := astrolab.NewCLITransport(binary).Send("query", nil)
	if err != nil {
		t.Fatalf("Send: %v", err)
	}
	if response.Result["n"] != json.Number(beyondFloat) {
		t.Errorf("n = %#v", response.Result["n"])
	}

	t.Setenv("ASTROLAB_FAKE_ENGINE_OUTPUT", `{"rows":[],"meta":{}} {}`)
	_, err = astrolab.NewCLITransport(binary).Send("query", nil)
	var protocol *astrolab.ProtocolError
	if !errors.As(err, &protocol) {
		t.Errorf("err = %#v, want *ProtocolError", err)
	}
}

// decode runs a result object the way a transport does: through ParseEnvelope.
func decode(t *testing.T, result string) (*astrolab.Result, error) {
	t.Helper()
	parsed, err := astrolab.ParseEnvelope([]byte(`{"ok":true,"id":"a","result":`+result+`}`), "a")
	if err != nil {
		t.Fatalf("ParseEnvelope: %v", err)
	}
	return astrolab.DecodeResult(&astrolab.Response{Result: parsed, Transport: "socket"})
}

const counters = `"rows_scanned":10,"skipped_lines":1,"duration_ms":5`

// oneColumn builds a result with a single column "v" and a single cell.
func oneColumn(column, value string) string {
	return `{"rows":[{"v":` + value + `}],"meta":{"columns":[` + column + `],` + counters + `}}`
}

func typed(kind string) string { return `{"name":"v","type":"` + kind + `"}` }

const money = `{"name":"v","type":"money","currency":"EGP","scale":2}`

func TestDecodeResultEndToEnd(t *testing.T) {
	result, err := decode(t, `{"rows":[{"n":`+beyondFloat+`,"amount":"`+beyondFloat+`","rate":2,"ok":true,
		"city":"Cairo","at":"2026-11-04T00:00:00Z","none":null}],
		"meta":{"columns":[{"name":"n","type":"i64"},{"name":"amount","type":"money","currency":"EGP","scale":2},
		{"name":"rate","type":"f64"},{"name":"ok","type":"bool"},{"name":"city","type":"string"},
		{"name":"at","type":"timestamp"},{"name":"none","type":"null"}],`+counters+`}}`)
	if err != nil {
		t.Fatalf("DecodeResult: %v", err)
	}
	want := astrolab.Row{
		"n": int64(9007199254740993), "amount": int64(9007199254740993), "rate": float64(2), "ok": true,
		"city": "Cairo", "at": "2026-11-04T00:00:00Z", "none": nil,
	}
	if !reflect.DeepEqual(result.Rows, []astrolab.Row{want}) {
		t.Errorf("rows = %#v", result.Rows)
	}
	if result.RawRows[0]["amount"] != beyondFloat || result.RawRows[0]["n"] != json.Number(beyondFloat) {
		t.Errorf("raw rows = %#v", result.RawRows)
	}
	amount := result.Meta.Columns[1]
	if amount != (astrolab.Column{Name: "amount", Type: "money", Currency: "EGP", Scale: 2}) {
		t.Errorf("column = %#v", amount)
	}
}

func TestDecodeResultNullIsNilForEveryType(t *testing.T) {
	columns := []string{money}
	for _, kind := range []string{"string", "i64", "f64", "bool", "timestamp", "null"} {
		columns = append(columns, typed(kind))
	}
	for _, column := range columns {
		result, err := decode(t, oneColumn(column, "null"))
		if err != nil {
			t.Errorf("%s: %v", column, err)
			continue
		}
		if value, present := result.Rows[0]["v"]; !present || value != nil {
			t.Errorf("%s: v = %#v", column, value)
		}
	}
}

func TestDecodeResultMeta(t *testing.T) {
	parsed, err := astrolab.ParseEnvelope([]byte(`{"ok":true,"id":"a","result":{"rows":[],"meta":{
		"spec_version":"1.0","engine_version":"0.1.0","columns":[],"rows_scanned":10,"skipped_lines":1,
		"duration_ms":5,"cache_hit":true,"partitions_scanned":31,"rollup_used":"daily","truncated":true,
		"effective_limits":{"timeout_ms":5000},
		"effective_window":{"from":"2026-11-04T00:00:00Z","to":"2026-12-04T00:00:00Z"},
		"tzdata_version":"2026b","skipped_null_identity":2,"warnings":["w"]}}}`), "a")
	if err != nil {
		t.Fatalf("ParseEnvelope: %v", err)
	}
	result, err := astrolab.DecodeResult(&astrolab.Response{Result: parsed, Transport: "cli", FallbackReason: "no daemon"})
	if err != nil {
		t.Fatalf("DecodeResult: %v", err)
	}
	partitions := int64(31)
	want := astrolab.Meta{
		Columns: []astrolab.Column{}, RowsScanned: 10, SkippedLines: 1, DurationMs: 5, CacheHit: true,
		EffectiveWindow:     &astrolab.Window{From: "2026-11-04T00:00:00Z", To: "2026-12-04T00:00:00Z"},
		EffectiveLimits:     map[string]int64{"timeout_ms": 5000},
		TzdataVersion:       "2026b",
		SkippedNullIdentity: 2,
		Warnings:            []string{"w", "transport_fallback: no daemon"},
		SpecVersion:         "1.0",
		EngineVersion:       "0.1.0",
		PartitionsScanned:   &partitions,
		RollupUsed:          "daily",
		Truncated:           true,
		Transport:           "cli",
		FallbackReason:      "no daemon",
	}
	if !reflect.DeepEqual(result.Meta, want) {
		t.Errorf("meta = %#v", result.Meta)
	}
	if result.Rows == nil || len(result.Rows) != 0 {
		t.Errorf("rows = %#v, want empty", result.Rows)
	}
}

func TestDecodeResultOptionalMetaMayBeAbsentOrNull(t *testing.T) {
	result, err := decode(t, `{"rows":[],"meta":{"columns":[],`+counters+`,"rollup_used":null,"partitions_scanned":null}}`)
	if err != nil {
		t.Fatalf("DecodeResult: %v", err)
	}
	m := result.Meta
	if m.EffectiveWindow != nil || m.PartitionsScanned != nil || m.RollupUsed != "" || m.SkippedNullIdentity != 0 ||
		m.FallbackReason != "" || len(m.Warnings) != 0 || m.Transport != "socket" {
		t.Errorf("meta = %#v", m)
	}
}

func TestDecodeResultRefusals(t *testing.T) {
	meta := func(extra string) string { return `{"rows":[],"meta":{"columns":[],` + counters + `,` + extra + `}}` }
	rows := func(rows string) string {
		return `{"rows":` + rows + `,"meta":{"columns":[` + typed("i64") + `],` + counters + `}}`
	}
	cases := map[string]string{
		"no rows":                   `{"meta":{"columns":[],` + counters + `}}`,
		"no meta":                   `{"rows":[]}`,
		"no columns":                `{"rows":[],"meta":{` + counters + `}}`,
		"column not an object":      `{"rows":[],"meta":{"columns":[1],` + counters + `}}`,
		"column without name":       oneColumn(`{"type":"i64"}`, "1"),
		"duplicate column":          oneColumn(typed("i64")+","+typed("i64"), "1"),
		"unknown column type":       oneColumn(typed("decimal"), `"1"`),
		"money without currency":    oneColumn(`{"name":"v","type":"money","scale":2}`, `"1"`),
		"money empty currency":      oneColumn(`{"name":"v","type":"money","currency":"","scale":2}`, `"1"`),
		"money without scale":       oneColumn(`{"name":"v","type":"money","currency":"EGP"}`, `"1"`),
		"money negative scale":      oneColumn(`{"name":"v","type":"money","currency":"EGP","scale":-1}`, `"1"`),
		"money fractional scale":    oneColumn(`{"name":"v","type":"money","currency":"EGP","scale":1.5}`, `"1"`),
		"money string scale":        oneColumn(`{"name":"v","type":"money","currency":"EGP","scale":"2"}`, `"1"`),
		"money huge scale":          oneColumn(`{"name":"v","type":"money","currency":"EGP","scale":256}`, `"1"`),
		"money bare number":         oneColumn(money, `1`),
		"money above int64":         oneColumn(money, `"9223372036854775808"`),
		"money below int64":         oneColumn(money, `"-9223372036854775809"`),
		"money leading plus":        oneColumn(money, `"+1"`),
		"money leading zero":        oneColumn(money, `"01"`),
		"money negative zero":       oneColumn(money, `"-0"`),
		"money fraction":            oneColumn(money, `"1.5"`),
		"money empty":               oneColumn(money, `""`),
		"i64 above int64":           oneColumn(typed("i64"), `9223372036854775808`),
		"i64 fraction":              oneColumn(typed("i64"), `1.0`),
		"i64 exponent":              oneColumn(typed("i64"), `1e3`),
		"i64 as string":             oneColumn(typed("i64"), `"1"`),
		"f64 as string":             oneColumn(typed("f64"), `"1.5"`),
		"f64 out of range":          oneColumn(typed("f64"), `1e999`),
		"bool as number":            oneColumn(typed("bool"), `1`),
		"string as number":          oneColumn(typed("string"), `1`),
		"timestamp as number":       oneColumn(typed("timestamp"), `1`),
		"null column with a value":  oneColumn(typed("null"), `0`),
		"string as object":          oneColumn(typed("string"), `{}`),
		"rows not an array":         rows(`{}`),
		"row not an object":         rows(`[1]`),
		"row null":                  rows(`[null]`),
		"undeclared column":         rows(`[{"v":1,"w":2}]`),
		"declared column missing":   rows(`[{}]`),
		"rows_scanned missing":      `{"rows":[],"meta":{"columns":[],"skipped_lines":1,"duration_ms":5}}`,
		"rows_scanned fraction":     meta(`"rows_scanned":1.5`),
		"skipped_null_identity bad": meta(`"skipped_null_identity":"1"`),
		"cache_hit not bool":        meta(`"cache_hit":1`),
		"truncated not bool":        meta(`"truncated":"no"`),
		"partitions not integer":    meta(`"partitions_scanned":"1"`),
		"rollup not string":         meta(`"rollup_used":1`),
		"limits not object":         meta(`"effective_limits":[]`),
		"limit not integer":         meta(`"effective_limits":{"timeout_ms":"1"}`),
		"window incomplete":         meta(`"effective_window":{"from":"2026-11-04T00:00:00Z"}`),
		"warnings not array":        meta(`"warnings":"w"`),
		"warning not string":        meta(`"warnings":[1]`),
	}
	for name, body := range cases {
		t.Run(name, func(t *testing.T) {
			result, err := decode(t, body)
			var decodeErr *astrolab.ResultDecodeError
			if !errors.As(err, &decodeErr) {
				t.Fatalf("result = %#v, err = %#v, want *ResultDecodeError", result, err)
			}
			if decodeErr.Message == "" || decodeErr.Error() != decodeErr.Message {
				t.Errorf("message = %q, Error() = %q", decodeErr.Message, decodeErr.Error())
			}
		})
	}
}

func TestDecodeResultErrorsDoNotQuoteCellValues(t *testing.T) {
	_, err := decode(t, oneColumn(typed("i64"), `"secret-value"`))
	if err == nil || strings.Contains(err.Error(), "secret-value") {
		t.Errorf("err = %v", err)
	}
}

func TestDecodeResultOfNilResponse(t *testing.T) {
	_, err := astrolab.DecodeResult(nil)
	var decodeErr *astrolab.ResultDecodeError
	if !errors.As(err, &decodeErr) {
		t.Errorf("err = %#v", err)
	}
}

func TestFormatMinor(t *testing.T) {
	cases := []struct {
		minor int64
		scale int
		want  string
	}{
		{45075, 2, "450.75"},
		{-5, 2, "-0.05"},
		{0, 2, "0.00"},
		{5, 3, "0.005"},
		{100, 2, "1.00"},
		{45075, 0, "45075"},
		{-45075, 0, "-45075"},
		{math.MaxInt64, 2, "92233720368547758.07"},
		{math.MinInt64, 2, "-92233720368547758.08"},
		{math.MinInt64, 0, "-9223372036854775808"},
		{int64(9007199254740993), 2, "90071992547409.93"},
	}
	for _, c := range cases {
		column := astrolab.Column{Name: "v", Type: "money", Currency: "EGP", Scale: c.scale}
		got, err := column.FormatMinor(c.minor)
		if err != nil || got != c.want {
			t.Errorf("FormatMinor(%d) scale %d = %q, %v; want %q", c.minor, c.scale, got, err, c.want)
		}
	}
	for _, column := range []astrolab.Column{
		{Name: "v", Type: "i64"},
		{Name: "v", Type: "money", Scale: -1},
		{Name: "v", Type: "money", Scale: 256},
	} {
		got, err := column.FormatMinor(1)
		var decodeErr *astrolab.ResultDecodeError
		if !errors.As(err, &decodeErr) {
			t.Errorf("%#v: got %q, err %v", column, got, err)
		}
	}
}

func TestWithRatio(t *testing.T) {
	result := &astrolab.Result{Rows: []astrolab.Row{
		{"errors": int64(1), "requests": int64(4)},
		{"errors": int64(1), "requests": int64(0)},
		{"errors": int64(1), "requests": nil},
		{"errors": nil, "requests": int64(4)},
		{"errors": 1.5, "requests": float64(3)},
		{"errors": int64(1), "requests": float64(0)},
		{"errors": "1", "requests": int64(4)},
		{"requests": int64(4)},
	}}
	want := []any{0.25, nil, nil, nil, 0.5, nil, nil, nil}

	for name, rows := range map[string][]astrolab.Row{
		"share":      result.WithRatio("errors", "requests", "share"),
		"error_rate": result.WithErrorRate(),
	} {
		if len(rows) != len(want) {
			t.Fatalf("%s: rows = %d", name, len(rows))
		}
		for i, row := range rows {
			if value, present := row[name]; !present || value != want[i] {
				t.Errorf("%s row %d = %#v, want %#v", name, i, value, want[i])
			}
		}
		if rows[0]["requests"] != int64(4) {
			t.Errorf("%s: other columns lost: %#v", name, rows[0])
		}
	}
	for i, row := range result.Rows {
		if _, present := row["share"]; present {
			t.Errorf("row %d was mutated", i)
		}
		if _, present := row["error_rate"]; present {
			t.Errorf("row %d was mutated", i)
		}
	}
}
