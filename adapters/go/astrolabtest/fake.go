// Package astrolabtest replaces the engine of an application's Astrolab package with a [Fake]
// that records tracked events and answers queries with stubbed rows:
//
//	func TestPayingTracksTheOrder(t *testing.T) {
//		client := laraveltest.New(t, bootstrap.Options())
//		analytics := astrolabtest.New(t, client)
//
//		client.Post("/orders/1/pay", nil).AssertRedirect("/orders/1")
//
//		analytics.AssertTracked("order_paid")
//	}
package astrolabtest

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// Money is a stubbed cell of a money column.
type Money struct {
	// Minor is the amount in minor units.
	Minor    int64
	Currency string
	Scale    int
}

// An Event is one tracked event.
type Event struct {
	Name, TS                  string
	UserID, SessionID, AnonID string
	// Props are the other properties. Integers are int64, other numbers float64.
	Props map[string]any
}

// A Fake is the engine of one test application. It is safe for concurrent use.
type Fake struct {
	t   testing.TB
	ctx context.Context

	mu       sync.Mutex
	events   []Event
	queries  []map[string]any
	reports  map[string][]astrolab.Row
	fallback []astrolab.Row
	logs     []map[string]any
	asked    []map[string]any
}

// New installs a [Fake] on the application that client tests, a *laraveltest.Client, and returns
// it. Failed assertions are reported on t. It fails the test if a fake is already installed.
func New(t testing.TB, client interface{ Context() context.Context }) *Fake {
	t.Helper()
	ctx := client.Context()
	transport, ok := astrolab.From(ctx).Transport().(*astrolab.SwappableTransport)
	if !ok {
		t.Fatal("astrolabtest.New: the application's client was not installed by astrolab.NewPackage")
	}
	if _, installed := transport.Current().(*Fake); installed {
		t.Fatal("astrolabtest.New: a fake is already installed; keep the one that call returned")
	}
	f := &Fake{t: t, ctx: context.WithoutCancel(ctx), reports: map[string][]astrolab.Row{}}
	transport.Swap(f)
	return f
}

// Report stubs the rows of the named report. A cell is nil, a string, a bool, an integer, a float
// or a [Money].
func (f *Fake) Report(name string, rows ...astrolab.Row) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.reports[strings.ReplaceAll(name, "-", "_")] = append([]astrolab.Row{}, rows...)
}

// Result stubs the rows of every query that has no stubbed report.
func (f *Fake) Result(rows ...astrolab.Row) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.fallback = append([]astrolab.Row{}, rows...)
}

// LogEntries stubs the entries of every question about a log, newest first. Each is an entry as
// docs/log-entries.md writes it, such as {"id": "1-0", "level": "ERROR", "message": "boom"}.
func (f *Fake) LogEntries(entries ...map[string]any) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.logs = append([]map[string]any{}, entries...)
}

// AskedEntries returns the questions that were asked about log entries.
func (f *Fake) AskedEntries() []map[string]any {
	f.mu.Lock()
	defer f.mu.Unlock()
	return slices.Clone(f.asked)
}

// logAnswer is the stubbed entries as the engine writes them.
func (f *Fake) logAnswer(source any) (map[string]any, error) {
	if f.logs == nil {
		return nil, errors.New("astrolabtest: no log entries for this question: stub them with LogEntries")
	}
	body, err := json.Marshal(map[string]any{
		"source": source, "parser": "", "entries": f.logs, "groups": []any{}, "next": nil,
		"complete": true, "reached": nil, "unreadable_lines": 0,
	})
	if err != nil {
		return nil, fmt.Errorf("astrolabtest: a log entry cannot be written as JSON: %w", err)
	}
	var result map[string]any
	decoder := json.NewDecoder(bytes.NewReader(body))
	decoder.UseNumber()
	return result, decoder.Decode(&result)
}

// Send implements [astrolab.Transport].
func (f *Fake) Send(op string, payload map[string]any) (*astrolab.Response, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	result := map[string]any{}
	switch op {
	case "ingest":
		events, _ := payload["events"].([]map[string]any)
		for _, event := range events {
			f.events = append(f.events, decodeEvent(event))
		}
	case "query":
		f.queries = append(f.queries, payload)
		rows := f.fallback
		if name, ok := payload["report"].(string); ok {
			if stubbed, found := f.reports[name]; found {
				rows = stubbed
			}
		}
		// An empty result would read as "no data", so the test has to say what it wants.
		if rows == nil {
			return nil, errors.New("astrolabtest: no result for this query: stub one with Report or Result")
		}
		var err error
		if result, err = encodeResult(rows); err != nil {
			return nil, err
		}
	case "entries":
		f.asked = append(f.asked, payload)
		var err error
		if result, err = f.logAnswer(payload["source"]); err != nil {
			return nil, err
		}
	case "export":
		f.queries = append(f.queries, payload)
	}
	return &astrolab.Response{Result: result, Transport: "fake"}, nil
}

// Queries returns the specs of the queries and exports that were run.
func (f *Fake) Queries() []map[string]any {
	f.mu.Lock()
	defer f.mu.Unlock()
	return slices.Clone(f.queries)
}

// Events sends what the tracker still holds and returns every tracked event.
func (f *Fake) Events() []Event {
	f.t.Helper()
	if err := astrolab.TrackerFrom(f.ctx).Flush(f.ctx); err != nil {
		f.t.Errorf("astrolabtest: flushing the tracker: %v", err)
	}
	f.mu.Lock()
	defer f.mu.Unlock()
	return slices.Clone(f.events)
}

// matching returns the number of events named name that every match accepts, and the names of
// all events.
func (f *Fake) matching(name string, match []func(Event) bool) (int, []string) {
	f.t.Helper()
	count := 0
	var names []string
	for _, event := range f.Events() {
		names = append(names, event.Name)
		if event.Name == name && !slices.ContainsFunc(match, func(m func(Event) bool) bool { return !m(event) }) {
			count++
		}
	}
	return count, names
}

// AssertTracked fails the test unless an event named name was tracked that match, if given,
// accepts.
func (f *Fake) AssertTracked(name string, match ...func(Event) bool) {
	f.t.Helper()
	if count, names := f.matching(name, match); count == 0 {
		f.t.Errorf("no matching %q event was tracked; tracked: %v", name, names)
	}
}

// AssertNotTracked fails the test if an event named name was tracked that match, if given,
// accepts.
func (f *Fake) AssertNotTracked(name string, match ...func(Event) bool) {
	f.t.Helper()
	if count, _ := f.matching(name, match); count > 0 {
		f.t.Errorf("%q was tracked %d time(s)", name, count)
	}
}

// AssertTrackedCount fails the test unless exactly want events named name were tracked.
func (f *Fake) AssertTrackedCount(name string, want int) {
	f.t.Helper()
	if count, _ := f.matching(name, nil); count != want {
		f.t.Errorf("%q was tracked %d time(s), want %d", name, count, want)
	}
}

// AssertNothingTracked fails the test if any event was tracked.
func (f *Fake) AssertNothingTracked() {
	f.t.Helper()
	if _, names := f.matching("", nil); len(names) > 0 {
		f.t.Errorf("events were tracked: %v", names)
	}
}

func decodeEvent(raw map[string]any) Event {
	text := func(key string) string {
		value, _ := raw[key].(string)
		return value
	}
	event := Event{
		Name: text("event"), TS: text("ts"),
		UserID: text("user_id"), SessionID: text("session_id"), AnonID: text("anon_id"),
		Props: map[string]any{},
	}
	properties, _ := raw["properties"].(map[string]any)
	for key, value := range properties {
		event.Props[key] = plain(value)
	}
	return event
}

func plain(value any) any {
	switch v := value.(type) {
	case json.Number:
		if i, err := v.Int64(); err == nil {
			return i
		}
		if f, err := v.Float64(); err == nil {
			return f
		}
	case map[string]any:
		for key, item := range v {
			v[key] = plain(item)
		}
	case []any:
		for i, item := range v {
			v[i] = plain(item)
		}
	}
	return value
}

// encodeResult writes the rows as the engine would answer them, typing each column by its values.
func encodeResult(rows []astrolab.Row) (map[string]any, error) {
	columns := map[string]map[string]any{}
	out := make([]any, len(rows))
	for i, row := range rows {
		encoded := map[string]any{}
		for name, value := range row {
			column := map[string]any{"name": name, "type": "null"}
			var cell any
			switch v := value.(type) {
			case nil:
			case string:
				column["type"], cell = "string", v
			case bool:
				column["type"], cell = "bool", v
			case int, int8, int16, int32, int64, uint, uint8, uint16, uint32:
				column["type"], cell = "i64", json.Number(fmt.Sprint(v))
			case float32, float64:
				column["type"], cell = "f64", json.Number(fmt.Sprint(v))
			case Money:
				column["type"], cell = "money", strconv.FormatInt(v.Minor, 10)
				column["currency"], column["scale"] = v.Currency, json.Number(strconv.Itoa(v.Scale))
			default:
				return nil, fmt.Errorf("astrolabtest: column %q has a %T, which no result can hold", name, value)
			}
			encoded[name] = cell
			switch known := columns[name]; {
			case known == nil || known["type"] == "null":
				columns[name] = column
			case cell != nil && known["type"] != column["type"]:
				return nil, fmt.Errorf("astrolabtest: column %q holds both %s and %s", name, known["type"], column["type"])
			}
		}
		out[i] = encoded
	}
	declared := []any{}
	for _, name := range slices.Sorted(maps.Keys(columns)) {
		declared = append(declared, columns[name])
	}
	zero := json.Number("0")
	return map[string]any{
		"rows": out,
		"meta": map[string]any{"columns": declared, "rows_scanned": zero, "skipped_lines": zero, "duration_ms": zero},
	}, nil
}
