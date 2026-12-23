// Command crossadapter drives the Laravel Go adapter through its public API for
// cross_adapter.sh and daemon_kill.sh. It is built into adapters/go with `go build -overlay`, so it
// needs no module of its own and always uses the adapter's pins.
//
//	spec|run <case>      one JSON line: the spec, or {rows, meta} or {error}
//	dk-query             the daemon_kill query
//	dk-ingest <marker>   track one batch and flush it
//	canon [path...]      canonical JSON of stdin: sorted keys, numbers by their literal text,
//	                     without the named keys ("meta.duration_ms")
//	rows                 how many rows the document on stdin has
//
// Settings come from CA_* environment variables only.
package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
	"time"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

func env(name, fallback string) string {
	if v := os.Getenv(name); v != "" {
		return v
	}
	return fallback
}

const (
	decFrom, decTo     = "2026-12-03T00:00:00Z", "2026-12-04T00:00:00Z"
	monthFrom, monthTo = "2026-11-04T00:00:00Z", "2026-12-04T00:00:00Z"
)

func dailyRevenue() astrolab.Query {
	return astrolab.New().Events("order_paid").Sum("amount", "").GroupBy("city").Daily()
}

// build is the builder chain for every case.
func build(client *astrolab.Client, name string) (astrolab.Query, error) {
	attempt := func(steps ...string) astrolab.Query {
		return astrolab.Funnel(steps...).Identity("user_id").Within("1 hour").
			Between("2026-11-10T00:00:00Z", "2026-11-11T00:00:00Z")
	}
	hits := func(zone string, days int) astrolab.Query {
		return astrolab.New().Events("hit").Count("n").Daily().Timezone(zone).LastDays(days)
	}
	logins := func() astrolab.Query {
		return astrolab.New().Events("login_failed").Count("failures").GroupBy("remote_addr").
			Threshold(20, "gte").PerMinutes(10).Between("2026-12-03T00:00:00Z", "2026-12-03T01:00:00Z")
	}
	all := func() astrolab.Query {
		return astrolab.New().Between("2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z")
	}
	var q astrolab.Query
	switch name {
	// spec/v1/examples
	case "adhoc-distinct-monthly":
		q = astrolab.New().WhereEq("city", "Cairo").CountDistinct("user_id", "").
			Between("2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z").Monthly()
	case "daily-revenue":
		q = dailyRevenue().Named("daily-revenue").Between(monthFrom, monthTo)
	case "export-revenue-csv":
		base, err := build(client, "daily-revenue")
		if err != nil {
			return q, err
		}
		q = base.Cached(600).ExportAs("revenue.csv")
	case "funnel-checkout":
		q = astrolab.Funnel("product_viewed", "added_to_cart", "order_paid").
			Identity("user_id").Within("1 day").Between(monthFrom, monthTo)
	case "nginx-error-rate":
		q = astrolab.OnLogs("nginx").Named("nginx_error_rate").ErrorRate().ByEndpoint().
			Between(decFrom, decTo).Bucket("none")
	case "nginx-slowest-endpoints":
		q = astrolab.OnLogs("nginx").SlowestEndpoints(10).Between(decFrom, decTo)
	case "retention-signup":
		q = astrolab.Retention("user_signed_up").Identity("user_id").Weekly().Days(1, 7, 30).
			Between("2026-06-01T00:00:00Z", monthTo)
	case "security-failed-logins":
		q = client.Security().FailedLogins().Threshold(20, "gte").PerMinutes(10).
			OrderBy("peak", "desc").Between(decFrom, decTo)

	// spec/conformance fixtures
	case "agg-daily-revenue-by-city":
		q = dailyRevenue().Named("daily_revenue").Between(monthFrom, "2026-11-07T00:00:00Z").
			OrderBy("bucket", "asc").OrderBy("city", "asc")
	case "nginx-p95-slowest":
		q = astrolab.OnLogs("nginx").Quantile("request_time", 0.95, "p95_request_time").
			Count("requests").GroupByAs("path", "endpoint").OrderBy("p95_request_time", "desc").
			Limit(10).Between(decFrom, decTo)
	case "funnel-three-step":
		q = astrolab.Funnel("product_viewed", "added_to_cart", "order_paid").Identity("user_id").
			Within("1 day").Between("2026-11-10T00:00:00Z", "2026-11-12T00:00:00Z")
	case "funnel-abandon-then-convert":
		q = attempt("product_viewed", "added_to_cart", "order_paid")
	case "funnel-duplicate-step-one-event", "funnel-duplicate-step-two-events":
		q = attempt("x", "x")
	case "funnel-equal-timestamps":
		q = attempt("a", "b")
	case "relative-window-africa-cairo":
		q = hits("Africa/Cairo", 3)
	case "relative-window-dst-spring-forward":
		q = hits("America/New_York", 7)
	case "threshold-sliding-evasion":
		q = logins().Sliding()
	case "threshold-tumbling-misses-evasion":
		q = logins().Tumbling()

	case "retention-first-ever":
		q = astrolab.Retention("signup").ReturnEvent("login").Identity("user_id").Daily().Days(1, 3).
			WhereEq("plan", "pro").Between("2026-11-02T00:00:00Z", "2026-11-05T00:00:00Z")
	case "retention-censored":
		q = astrolab.Retention("session_start").Identity("user_id").Weekly().Days(0, 1, 7).
			Between("2026-11-02T00:00:00Z", "2026-11-10T00:00:00Z")
	case "retention-dst-cairo":
		q = astrolab.Retention("signup").ReturnEvent("login").Identity("user_id").Daily().Days(1).
			Timezone("Africa/Cairo").Between("2026-10-27T21:00:00Z", "2026-10-29T22:00:00Z")

	// exact money beyond 2^53, from the script's own input
	case "money-beyond-2-53":
		q = all().Events("order_paid").Sum("amount", "").Min("amount", "").Max("amount", "").
			GroupBy("city").OrderBy("city", "asc")

	// failing queries
	case "error-source-unknown":
		q = astrolab.OnLogs("nope").Count("n").Between(decFrom, decTo)
	case "error-field-not-allowed":
		q = all().Count("n").GroupBy("user_id")
	case "error-security-not-configured":
		q = client.Security().FailedLogins().Threshold(20, "gte").PerMinutes(10).Between(decFrom, decTo)
	case "error-limit-exceeded":
		q = all().Count("n")
	case "error-money-not-minor-units", "error-arithmetic-overflow":
		q = all().Sum("amount", "")
	case "error-bad-timezone":
		q = all().Count("n").Daily().Timezone("Mars/Olympus")

	// daemon_kill.sh
	case "dk":
		q = astrolab.New().Events("order_paid").Count("n").Sum("amount", "").GroupBy("city").
			OrderBy("city", "asc").Between("2026-11-10T00:00:00Z", "2026-11-11T00:00:00Z")
	default:
		return q, fmt.Errorf("unknown case %q", name)
	}
	return q, nil
}

// code is the stable code of a failure, or its Go type when it has none.
func code(err error) string {
	var engine *astrolab.EngineError
	var unavailable *astrolab.UnavailableError
	var config *astrolab.ConfigError
	switch {
	case errors.As(err, &engine):
		return engine.Code
	case errors.As(err, &unavailable):
		return astrolab.CodeEngineUnavailable
	case errors.As(err, &config):
		return config.Code
	}
	return fmt.Sprintf("%T", err)
}

func encode(w io.Writer, value any, indent string) error {
	encoder := json.NewEncoder(w)
	encoder.SetEscapeHTML(false)
	encoder.SetIndent("", indent)
	return encoder.Encode(value)
}

// decode reads exactly one JSON document, keeping every number as written.
func decode(in io.Reader) (any, error) {
	decoder := json.NewDecoder(in)
	decoder.UseNumber()
	var value any
	if err := decoder.Decode(&value); err != nil {
		return nil, err
	}
	if _, err := decoder.Token(); err != io.EOF {
		return nil, errors.New("more than one JSON document")
	}
	return value, nil
}

// canon writes a document with sorted keys, without the keys named by dotted paths.
func canon(in io.Reader, out io.Writer, exclude []string) error {
	value, err := decode(in)
	if err != nil {
		return err
	}
	for _, path := range exclude {
		object, _ := value.(map[string]any)
		keys := strings.Split(path, ".")
		for _, key := range keys[:len(keys)-1] {
			object, _ = object[key].(map[string]any)
		}
		delete(object, keys[len(keys)-1])
	}
	return encode(out, value, " ")
}

func rows(in io.Reader) (int, error) {
	value, err := decode(in)
	if err != nil {
		return 0, err
	}
	object, _ := value.(map[string]any)
	list, ok := object["rows"].([]any)
	if !ok {
		return 0, errors.New(`no "rows" array`)
	}
	return len(list), nil
}

func nilIfEmpty(s string) any {
	if s == "" {
		return nil
	}
	return s
}

func answer(result *astrolab.Result) map[string]any {
	m := result.Meta
	columns := make([]map[string]any, 0, len(m.Columns))
	for _, c := range m.Columns {
		column := map[string]any{"name": c.Name, "type": c.Type}
		if c.Type == "money" {
			column["currency"], column["scale"] = c.Currency, c.Scale
		}
		columns = append(columns, column)
	}
	var window any
	if m.EffectiveWindow != nil {
		window = map[string]any{"from": m.EffectiveWindow.From, "to": m.EffectiveWindow.To}
	}
	warnings := []string{}
	for _, w := range m.Warnings {
		if !strings.HasPrefix(w, "transport_fallback: ") {
			warnings = append(warnings, w)
		}
	}
	return map[string]any{
		"rows": result.RawRows,
		"meta": map[string]any{
			"spec_version": m.SpecVersion, "columns": columns, "engine_version": m.EngineVersion,
			"rows_scanned": m.RowsScanned, "skipped_lines": m.SkippedLines, "cache_hit": m.CacheHit,
			"partitions_scanned": m.PartitionsScanned, "rollup_used": nilIfEmpty(m.RollupUsed),
			"duration_ms": m.DurationMs,
			"truncated":   m.Truncated, "effective_limits": m.EffectiveLimits, "effective_window": window,
			"tzdata_version": m.TzdataVersion, "skipped_null_identity": m.SkippedNullIdentity,
			"warnings": warnings,
		},
	}
}

type recorder struct{ lines []string }

func (r *recorder) Printf(format string, v ...any) {
	r.lines = append(r.lines, fmt.Sprintf(format, v...))
}

// mode is CA_MODE in the other adapters' words: Go calls the daemon-only mode "socket".
func mode() string {
	if m := env("CA_MODE", astrolab.ModeCLI); m != "daemon" {
		return m
	}
	return astrolab.ModeSocket
}

func run(op, name string) (any, error) {
	log := &recorder{}
	security := astrolab.SecurityConfig{FailedLogins: astrolab.FailedLoginsConfig{
		OutcomeField: "outcome", FailedValue: "failed", ActorField: "remote_addr",
	}}
	if source := os.Getenv("CA_SECURITY"); source != "" {
		security.Source, security.SourceKind = source, "logs"
	}
	client, err := astrolab.NewClient(astrolab.Config{
		Mode:         mode(),
		Socket:       env("CA_SOCKET", "/nonexistent/astrolab.sock"),
		Binary:       env("CA_BINARY", "/nonexistent/astrolab"),
		EngineConfig: os.Getenv("CA_CONFIG"),
		Timeout:      60 * time.Second,
		Security:     security,
		Log:          log,
	})
	if err != nil {
		return nil, err
	}
	ctx := context.Background()
	if op == "dk-ingest" {
		tracker, err := astrolab.NewTracker(astrolab.TrackerOptions{
			Transport: client.Transport(), Log: log, FlushInterval: -1,
		})
		if err != nil {
			return nil, err
		}
		if err := tracker.Track(ctx, "dk_ingest", astrolab.Props{"marker": name}); err != nil {
			return nil, err
		}
		failure := tracker.Flush(ctx)
		// A second flush and Close, with nothing new tracked, must send nothing.
		again := errors.Join(tracker.Flush(ctx), tracker.Close(ctx))
		out := map[string]any{"warnings": log.lines}
		if failure != nil {
			out["error"] = code(failure)
		}
		return out, again
	}
	if op == "dk-query" {
		name = "dk"
	}
	query, err := build(client, name)
	if err != nil {
		return nil, err
	}
	switch op {
	case "spec":
		spec, err := query.JSON()
		return json.RawMessage(spec), err
	case "run", "dk-query":
		result, err := client.Get(ctx, query)
		if err != nil {
			return nil, err
		}
		if op == "dk-query" {
			return map[string]any{"rows": result.RawRows, "transport": result.Meta.Transport}, nil
		}
		return answer(result), nil
	}
	return nil, fmt.Errorf("unknown operation %q", op)
}

func main() {
	if len(os.Args) < 2 {
		os.Exit(2)
	}
	switch os.Args[1] {
	case "canon":
		if err := canon(os.Stdin, os.Stdout, os.Args[2:]); err != nil {
			fmt.Fprintln(os.Stderr, "canon:", err)
			os.Exit(1)
		}
		return
	case "rows":
		n, err := rows(os.Stdin)
		if err != nil {
			fmt.Fprintln(os.Stderr, "rows:", err)
			os.Exit(1)
		}
		fmt.Println(n)
		return
	}
	name := "dk"
	if len(os.Args) > 2 {
		name = os.Args[2]
	}
	value, err := run(os.Args[1], name)
	if err != nil {
		value = map[string]any{"error": code(err)}
	}
	var out bytes.Buffer
	if err := encode(&out, value, ""); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	os.Stdout.Write(out.Bytes())
}
