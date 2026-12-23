package astrolab_test

// The tests of this file run the adapter against a real engine binary, named by
// ASTROLAB_TEST_ENGINE; without it they are skipped. Every one works in its own temporary
// application, whose astrolab.toml is written by astrolab:install.

import (
	"context"
	"encoding/binary"
	"errors"
	"io"
	"io/fs"
	"log"
	"log/slog"
	"net"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/console"
	"go.laravel.com/laraveltest"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

const engineVariable = "ASTROLAB_TEST_ENGINE"

type installation struct {
	binary, sha, base, socket string
	log                       *syncLogger
	configure                 []func(*astrolab.Settings)
}

// install creates an application in a temporary directory and runs astrolab:install in it.
func install(t *testing.T, configure ...func(*astrolab.Settings)) *installation {
	t.Helper()
	binary := os.Getenv(engineVariable)
	if binary == "" {
		t.Skip(engineVariable + " is not set to the path of an engine binary: the real engine is not tested")
	}
	// Not t.TempDir: it carries the test's name, and a Unix socket path is limited to about 100 bytes.
	base, err := os.MkdirTemp("", "ast")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { os.RemoveAll(base) })
	if err := os.MkdirAll(filepath.Join(base, "storage", "logs"), 0o750); err != nil {
		t.Fatal(err)
	}
	i := &installation{
		binary: binary, sha: sum(t, binary), base: base,
		socket: filepath.Join(base, "storage", "astrolab", "astrolab.sock"),
		log:    &syncLogger{}, configure: configure,
	}
	i.app(t, astrolab.ModeAuto).Command("astrolab:install").AssertSuccessful()
	return i
}

func (i *installation) options(mode string, extra ...func(*astrolab.Settings)) laravel.Options {
	all := []func(*astrolab.Settings){func(s *astrolab.Settings) {
		s.Mode, s.Binary, s.SHA256, s.Log = mode, i.binary, i.sha, i.log
		// A loaded machine must not turn a slow child process into a failure.
		s.Timeout = 30 * time.Second
	}}
	all = append(append(all, i.configure...), extra...)
	return laravel.Options{Packages: []laravel.Package{astrolab.NewPackage(all...)}}
}

func (i *installation) app(t *testing.T, mode string, extra ...func(*astrolab.Settings)) *laraveltest.Client {
	t.Helper()
	return laraveltest.New(t, i.options(mode, extra...), laraveltest.Env(map[string]string{"APP_BASE_PATH": i.base}))
}

// startDaemon runs astrolab:daemon until the test ends or the returned function is called.
func (i *installation) startDaemon(t *testing.T) (stop func()) {
	t.Helper()
	opts := i.options(astrolab.ModeSocket)
	opts.Config = laraveltest.Config()
	opts.Config.App.BasePath = i.base
	app, err := laravel.New(opts)
	if err != nil {
		t.Fatal(err)
	}
	output := &syncBuffer{written: make(chan struct{}, 1)}
	// The deadline stops the daemon before go test's own timeout would orphan it.
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	done := make(chan struct{})
	var failure error
	go func() {
		defer close(done)
		failure = app.Call(ctx, console.New(nil, output, output), "astrolab:daemon")
	}()
	stop = sync.OnceFunc(func() {
		cancel()
		<-done
		app.Close()
		if failure != nil {
			t.Errorf("astrolab:daemon: %v\n%s", failure, output.String())
		}
	})
	t.Cleanup(stop)

	ping := astrolab.NewSocketTransport(i.socket)
	for deadline := time.Now().Add(30 * time.Second); ; time.Sleep(20 * time.Millisecond) {
		if _, err := ping.Send("ping", nil); err == nil {
			return stop
		}
		select {
		case <-done:
			t.Fatalf("the daemon exited: %v\n%s", failure, output.String())
		default:
		}
		if time.Now().After(deadline) {
			t.Fatalf("the daemon did not answer\n%s", output.String())
		}
	}
}

// both is one client per transport over the same installation, with a daemon running.
func (i *installation) both(t *testing.T) map[string]*laraveltest.Client {
	t.Helper()
	i.startDaemon(t)
	return map[string]*laraveltest.Client{
		"cli":    i.app(t, astrolab.ModeCLI),
		"socket": i.app(t, astrolab.ModeSocket),
	}
}

type tracked struct {
	name  string
	props astrolab.Props
}

// send tracks the events with the application's tracker and flushes them as one batch.
func send(t *testing.T, client *laraveltest.Client, events ...tracked) {
	t.Helper()
	ctx := client.Context()
	tracker := astrolab.TrackerFrom(ctx)
	for _, event := range events {
		if err := tracker.Track(ctx, event.name, event.props); err != nil {
			t.Fatal(err)
		}
	}
	if err := tracker.Flush(ctx); err != nil {
		t.Fatalf("flush: %v", err)
	}
}

func ask(t *testing.T, client *laraveltest.Client, query astrolab.Query) *astrolab.Result {
	t.Helper()
	ctx := client.Context()
	result, err := astrolab.From(ctx).Get(ctx, query)
	if err != nil {
		spec, _ := query.JSON()
		t.Fatalf("query %s: %v", spec, err)
	}
	return result
}

func january(q astrolab.Query) astrolab.Query {
	return q.Between("2026-01-01T00:00:00Z", "2026-02-01T00:00:00Z")
}

// today is an absolute window around now: a relative one ends at the last full minute.
func today(q astrolab.Query) astrolab.Query {
	return q.BetweenTime(time.Now().Add(-time.Hour), time.Now().Add(time.Hour))
}

// stored returns the number of events of that name, in January 2026.
func stored(t *testing.T, client *laraveltest.Client, event string) int64 {
	t.Helper()
	rows := ask(t, client, january(astrolab.New().Events(event).Count("n"))).Rows
	if len(rows) == 0 {
		return 0
	}
	return rows[0]["n"].(int64)
}

func wantRows(t *testing.T, got []astrolab.Row, want ...astrolab.Row) {
	t.Helper()
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("rows = %v, want %v", got, want)
	}
}

const noon = "2026-01-15T12:00:00Z"

func TestEngineCLIAndSocketStoreAndReturnTheSameRows(t *testing.T) {
	i := install(t)
	clients := i.both(t)

	for transport, client := range clients {
		send(t, client,
			tracked{"signup", astrolab.Props{"ts": noon, "user_id": transport + "-1", "plan": "pro"}},
			tracked{"signup", astrolab.Props{"ts": noon, "user_id": transport + "-2", "plan": "free"}},
			tracked{"app_opened", nil},
		)
	}

	for transport, client := range clients {
		byPlan := ask(t, client, january(astrolab.New().Events("signup").
			Count("n").CountDistinct("user_id", "users").GroupBy("plan").OrderBy("plan", "asc")))
		if byPlan.Meta.Transport != transport {
			t.Errorf("answered by %s, want %s", byPlan.Meta.Transport, transport)
		}
		wantRows(t, byPlan.Rows,
			astrolab.Row{"plan": "free", "n": int64(2), "users": int64(2)},
			astrolab.Row{"plan": "pro", "n": int64(2), "users": int64(2)},
		)
		wantRows(t, ask(t, client, january(astrolab.New().Events("signup").WhereEq("plan", "pro").Count("n"))).Rows,
			astrolab.Row{"n": int64(2)})
		// No properties and no ts: accepted, and counted where "now" is.
		wantRows(t, ask(t, client, today(astrolab.New().Events("app_opened").Count("n"))).Rows,
			astrolab.Row{"n": int64(2)})
	}
	if lines := i.log.all(); len(lines) != 0 {
		t.Fatalf("logged %q", lines)
	}
}

// A batch far over the 256 KiB frame cap arrives whole, in several requests.
func TestEngineStoresABatchLargerThanOneFrame(t *testing.T) {
	i := install(t)
	clients := i.both(t)
	// Bytes that JSON escapes differently between encoders, repeated to about 700 bytes.
	filler := strings.Repeat("<a&b>\u2028\"é", 70)
	const total = 1200

	for transport, client := range clients {
		event := "bulk_" + transport
		events := make([]tracked, total)
		for n := range events {
			events[n] = tracked{event, astrolab.Props{"ts": noon, "filler": filler, "amount": 1}}
		}
		send(t, client, events...)

		wantRows(t, ask(t, client, january(astrolab.New().Events(event).Count("n").Sum("amount", "revenue"))).Rows,
			astrolab.Row{"n": int64(total), "revenue": int64(total)})
	}
	if lines := i.log.all(); len(lines) != 0 {
		t.Fatalf("logged %q", lines)
	}
}

func TestEngineKeepsMoneyExact(t *testing.T) {
	i := install(t)
	clients := i.both(t)
	const large = int64(1)<<53 + 1 // the first integer a float64 cannot hold
	send(t, clients["cli"], tracked{"purchase", astrolab.Props{"ts": noon, "amount": large}})
	send(t, clients["socket"], tracked{"purchase", astrolab.Props{"ts": noon, "amount": 2}})

	for _, client := range clients {
		result := ask(t, client, january(astrolab.New().Events("purchase").Sum("amount", "revenue")))
		wantRows(t, result.Rows, astrolab.Row{"revenue": large + 2})
		column := result.Meta.Columns[0]
		if column.Type != "money" || column.Currency != "EGP" || column.Scale != 2 {
			t.Fatalf("column = %+v", column)
		}
		if result.RawRows[0]["revenue"] != "9007199254740995" {
			t.Fatalf("raw = %v", result.RawRows[0])
		}
		if text, err := column.FormatMinor(large + 2); err != nil || text != "90071992547409.95" {
			t.Fatalf("formatted %q, %v", text, err)
		}
	}
}

func TestEngineCountsAnOffsetTimestampOnItsCairoDay(t *testing.T) {
	i := install(t)
	clients := i.both(t)
	// Both are on 14 January in UTC; the second is on the 15th in Cairo.
	send(t, clients["cli"], tracked{"visit", astrolab.Props{"ts": "2026-01-14T23:30:00+02:00"}})
	send(t, clients["socket"], tracked{"visit", astrolab.Props{
		"ts": time.Date(2026, 1, 15, 0, 30, 0, 0, time.FixedZone("", 2*3600)),
	}})

	for _, client := range clients {
		rows := ask(t, client, astrolab.New().Events("visit").Count("n").Daily().Timezone("Africa/Cairo").
			Between("2026-01-10T00:00:00+02:00", "2026-01-20T00:00:00+02:00")).Rows
		days := map[string]int64{}
		for _, row := range rows {
			start, err := time.Parse(time.RFC3339, row["bucket"].(string))
			if err != nil {
				t.Fatal(err)
			}
			if n := row["n"].(int64); n != 0 {
				days[start.UTC().Format(time.RFC3339)] = n
			}
		}
		want := map[string]int64{"2026-01-13T22:00:00Z": 1, "2026-01-14T22:00:00Z": 1}
		if !reflect.DeepEqual(days, want) {
			t.Fatalf("Cairo days = %v (%v), want %v", days, rows, want)
		}
	}
}

func TestEngineRejectionsAreWarnedAndTheRestOfTheBatchStored(t *testing.T) {
	// The adapter checks a money field by its top-level name only, so a nested float reaches the
	// engine, which refuses that event.
	i := install(t, func(s *astrolab.Settings) {
		s.Sources["events"].Money["order.total"] = astrolab.Money{Currency: "EGP", Scale: 2}
	})
	clients := i.both(t)

	for transport, client := range clients {
		before := len(i.log.all())
		event := "purchase_" + transport
		send(t, client,
			tracked{event, astrolab.Props{"ts": noon, "amount": 100}},
			tracked{event, astrolab.Props{"ts": noon, "order": map[string]any{"total": 1.5}, "note": "SECRET"}},
			tracked{event, astrolab.Props{"ts": noon, "amount": 200}},
		)

		want := "astrolab ingest: events were rejected by the engine (events=1 codes=money_must_be_minor_units)"
		if lines := i.log.all()[before:]; !slices.Equal(lines, []string{want}) {
			t.Fatalf("%s logged %q", transport, lines)
		}
		wantRows(t, ask(t, client, january(astrolab.New().Events(event).Count("n").Sum("amount", "revenue"))).Rows,
			astrolab.Row{"n": int64(2), "revenue": int64(300)})
	}
}

func TestEngineErrorsAreTypedThroughBothTransports(t *testing.T) {
	i := install(t)
	clients := i.both(t)
	// Something must be stored: the engine cannot read a raw event store that was never written.
	send(t, clients["cli"], tracked{"signup", astrolab.Props{"ts": noon, "user_id": 1}})

	for transport, client := range clients {
		ctx := client.Context()
		query := func(q astrolab.Query) error {
			_, err := astrolab.From(ctx).Get(ctx, q)
			return err
		}
		_, invalid := astrolab.From(ctx).Transport().Send("query", map[string]any{"spec_version": "1.0"})

		for code, err := range map[string]error{
			astrolab.CodeSourceUnknown: query(january(astrolab.OnLogs("nope").Count("n"))),
			"spec_invalid":             invalid,
		} {
			var engine *astrolab.EngineError
			if !errors.As(err, &engine) || engine.Code != code {
				t.Errorf("%s: %v (%T), want the engine's %s", transport, err, err, code)
				continue
			}
			if engine.Message == "" || strings.Contains(err.Error(), i.base) {
				t.Errorf("%s: message %q", transport, err.Error())
			}
			if code == astrolab.CodeSourceUnknown && engine.Details["source"] != "nope" {
				t.Errorf("%s: details %v", transport, engine.Details)
			}
		}
	}
}

func TestEngineRetentionAnswersWithoutACompaction(t *testing.T) {
	i := install(t)
	clients := i.both(t)
	send(t, clients["cli"],
		tracked{"signup", astrolab.Props{"ts": noon, "user_id": 1}},
		tracked{"signup", astrolab.Props{"ts": noon, "user_id": 2}})
	for transport, client := range clients {
		ctx := client.Context()
		result, err := astrolab.From(ctx).Get(ctx, january(astrolab.Retention("signup").
			Identity("user_id").Daily().Days(0)))
		if err != nil {
			t.Fatalf("%s: %v", transport, err)
		}
		if len(result.Rows) != 1 || result.Rows[0]["cohort_size"] != int64(2) || result.Rows[0]["returned"] != int64(2) {
			t.Errorf("%s: rows %v", transport, result.Rows)
		}
	}
}

func TestEngineAutoModeFallsBackToTheCLIAndSaysSo(t *testing.T) {
	i := install(t)
	client := i.app(t, astrolab.ModeAuto)
	stale := func() {
		listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: i.socket, Net: "unix"})
		if err != nil {
			t.Fatal(err)
		}
		listener.SetUnlinkOnClose(false)
		listener.Close()
	}

	// First with no socket at all, then with one nothing listens on.
	for n, prepare := range []func(){func() {}, stale} {
		prepare()
		before := len(i.log.all())
		send(t, client, tracked{"signup", astrolab.Props{"ts": noon}})

		lines := i.log.all()[before:]
		if len(lines) != 1 || !strings.Contains(lines[0], "falling back to the CLI (op=ingest)") {
			t.Fatalf("logged %q", lines)
		}
		result := ask(t, client, january(astrolab.New().Events("signup").Count("n")))
		wantRows(t, result.Rows, astrolab.Row{"n": int64(n + 1)})
		if result.Meta.Transport != "cli" || result.Meta.FallbackReason == "" {
			t.Fatalf("transport %q, fallback %q", result.Meta.Transport, result.Meta.FallbackReason)
		}
	}

	// With a daemon listening there is no fallback.
	if err := os.Remove(i.socket); err != nil {
		t.Fatal(err)
	}
	i.startDaemon(t)
	result := ask(t, client, january(astrolab.New().Events("signup").Count("n")))
	if result.Meta.Transport != "socket" || result.Meta.FallbackReason != "" {
		t.Fatalf("transport %q, fallback %q", result.Meta.Transport, result.Meta.FallbackReason)
	}
}

// A daemon that took a batch and then failed may have stored it: the CLI must not send it again.
func TestEngineAutoModeNeverResendsADeliveredBatch(t *testing.T) {
	i := install(t)
	client := i.app(t, astrolab.ModeAuto)
	listener, err := net.Listen("unix", i.socket)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	received := make(chan int, 8)
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			header := make([]byte, 4)
			if _, err := io.ReadFull(conn, header); err == nil {
				n, _ := io.CopyN(io.Discard, conn, int64(binary.BigEndian.Uint32(header)))
				received <- int(n)
			}
			conn.Close()
		}
	}()

	ctx := client.Context()
	tracker := astrolab.TrackerFrom(ctx)
	if err := tracker.Track(ctx, "signup", astrolab.Props{"ts": noon}); err != nil {
		t.Fatal(err)
	}
	err = tracker.Flush(ctx)

	var unavailable *astrolab.UnavailableError
	if !errors.As(err, &unavailable) || !unavailable.RequestMayHaveBeenDelivered {
		t.Fatalf("flush: %v", err)
	}
	if len(received) != 1 {
		t.Fatalf("the daemon received %d requests", len(received))
	}
	listener.Close()
	// Nothing reached the real store, which the sentinel shows is being read.
	send(t, client, tracked{"sentinel", astrolab.Props{"ts": noon}})
	if got := stored(t, client, "sentinel"); got != 1 {
		t.Fatalf("sentinel = %d", got)
	}
	if got := stored(t, client, "signup"); got != 0 {
		t.Fatalf("the delivered batch was sent again: %d events", got)
	}
}

func TestEngineDoctor(t *testing.T) {
	i := install(t)

	healthy := func(client *laraveltest.Client) *laraveltest.CommandResult {
		return client.Command("astrolab:doctor").AssertSuccessful().
			AssertOutputContains("configuration: --config (astrolab.toml)").
			AssertOutputContains("engine.sha256 matches this binary").
			AssertOutputContains("0 failed").
			AssertErrorOutputContains("engine version: 0.1.0").
			AssertErrorOutputContains("matches the settings").
			AssertErrorOutputContains("no failures")
	}
	healthy(i.app(t, astrolab.ModeAuto))
	i.startDaemon(t)
	healthy(i.app(t, astrolab.ModeAuto)).AssertOutputContains("daemon answered ping")

	missing := i.app(t, astrolab.ModeCLI, func(s *astrolab.Settings) { s.Binary = filepath.Join(i.base, "nope") })
	missing.Command("astrolab:doctor").AssertFailed().
		AssertErrorOutputContains("engine binary: Engine binary not found").
		AssertErrorOutputContains("engine: unreachable (engine_unavailable)")
}

// Every setting the package can write must be one the engine reads.
func TestEngineReadsEverySettingOfTheGeneratedConfiguration(t *testing.T) {
	i := install(t, func(s *astrolab.Settings) {
		s.WriterID = "go-test"
		s.Limits = map[string]any{"timeout_ms": 8000, "max_result_rows": int64(500)}
		s.Storage = map[string]any{"retention_days_raw": 30}
		s.Ingest = map[string]any{
			"allowlist": map[string]any{"signup": []string{"plan", "city"}},
			"privacy":   map[string]any{"ip_strategy": "redact", "redact_emails": true},
		}
		s.Security = astrolab.SecurityConfig{Source: "nginx", FailedLogins: astrolab.FailedLoginsConfig{
			OutcomeField: "status", FailedValue: 401, ActorField: "endpoint",
		}}
		s.Sources["events"] = astrolab.Source{
			Kind: "events", Queryable: []string{"event", "ts", "plan", "city", "user_id"}, OnInvalidMoney: "skip_record",
		}
		s.Sources["nginx"] = astrolab.Source{
			Kind: "logs", Parser: "nginx_combined_request_time",
			LogFormat: `$remote_addr - $remote_user [$time_local] "$request" $status $body_bytes_sent "$http_referer" "$http_user_agent" $request_time`,
			BaseDir:   "storage/logs", Glob: "access.log*", Timezone: "UTC", UnmatchedEndpoint: "path",
			EndpointRules: []string{"/users/:id"},
		}
		s.Sources["shop"] = astrolab.Source{
			Kind: "database", DSNEnv: "SHOP_DSN", Tables: map[string][]string{"orders": {"id", "total"}},
		}
	})
	line := `10.0.0.1 - - [15/Jan/2026:12:00:00 +0000] "GET /users/7 HTTP/1.1" 200 12 "-" "curl" 0.250` + "\n"
	if err := os.WriteFile(filepath.Join(i.base, "storage", "logs", "access.log"), []byte(line), 0o640); err != nil {
		t.Fatal(err)
	}
	client := i.app(t, astrolab.ModeCLI)

	send(t, client, tracked{"signup", astrolab.Props{"ts": noon, "plan": "pro", "city": "Cairo", "extra": "x"}})
	result := ask(t, client, january(astrolab.New().Events("signup").Count("n").GroupBy("city")))
	wantRows(t, result.Rows, astrolab.Row{"city": "Cairo", "n": int64(1)})
	if got := result.Meta.EffectiveLimits; got["timeout_ms"] != 8000 || got["max_result_rows"] != 500 {
		t.Fatalf("effective limits = %v", got)
	}
	raw := read(t, filepath.Join(i.base, "storage", "astrolab", "events", "raw", "dt=2026-01-15", "events-go-test.ndjson"))
	if strings.Contains(raw, "extra") {
		t.Fatalf("the allowlist was not applied: %s", raw)
	}

	ctx := client.Context()
	_, err := astrolab.From(ctx).Get(ctx, january(astrolab.New().WhereEq("secret", "x").Count("n")))
	if !errors.Is(err, &astrolab.EngineError{Code: astrolab.CodeFieldNotAllowed}) {
		t.Fatalf("outside queryable: %v", err)
	}

	slow := ask(t, client, january(astrolab.OnLogs("nginx").SlowestEndpoints(5)))
	if len(slow.Rows) != 1 || slow.Rows[0]["endpoint"] != "/users/:id" || slow.Rows[0]["requests"] != int64(1) {
		t.Fatalf("slowest = %v", slow.Rows)
	}
	ask(t, client, january(astrolab.From(ctx).Security().FailedLogins().Threshold(1, "gte").PerMinutes(10)))
}

// runAsTheApplicationDoes runs a command through App.Run, which alone makes the application's
// logger the default one, with a daily JSON log channel.
func runAsTheApplicationDoes(t *testing.T, opts laravel.Options, base, command string) {
	t.Helper()
	t.Setenv("APP_BASE_PATH", base)
	t.Setenv("LOG_CHANNEL", "daily")
	t.Setenv("LOG_FORMAT", "json")
	logger, writer, flags, args := slog.Default(), log.Writer(), log.Flags(), os.Args
	defer func() {
		slog.SetDefault(logger)
		log.SetOutput(writer)
		log.SetFlags(flags)
		os.Args = args
	}()

	app, err := laravel.New(opts)
	if err != nil {
		t.Fatal(err)
	}
	defer app.Close()
	os.Args = []string{args[0], command}
	if err := app.Run(t.Context()); err != nil {
		t.Fatal(err)
	}
}

// The default app_log source must read what the application's own daily JSON log channel writes.
func TestEngineReadsTheApplicationsJSONLog(t *testing.T) {
	i := install(t, func(s *astrolab.Settings) {
		s.Security.Source = "app_log"
		s.Security.FailedLogins.ActorField = "account"
	})
	opts := i.options(astrolab.ModeCLI)
	opts.Commands = []laravel.Command{&appCommand{run: func(ctx context.Context) error {
		for range 3 {
			slog.WarnContext(ctx, "login failed", "outcome", "failed", "account", "a-1", "status", 401)
		}
		slog.InfoContext(ctx, "login", "outcome", "ok", "account", "a-2", "status", 200)
		return nil
	}}}
	runAsTheApplicationDoes(t, opts, i.base, "app:once")
	client := i.app(t, astrolab.ModeCLI)

	result := ask(t, client, today(astrolab.OnLogs("app_log").
		Where(astrolab.In("message", "login", "login failed")).
		Count("n").GroupBy("level").GroupBy("message").OrderBy("n", "desc")))
	wantRows(t, result.Rows,
		astrolab.Row{"level": "warning", "message": "login failed", "n": int64(3)},
		astrolab.Row{"level": "info", "message": "login", "n": int64(1)},
	)
	if result.Meta.SkippedLines != 0 {
		t.Fatalf("skipped %d lines", result.Meta.SkippedLines)
	}

	errorRate := ask(t, client, today(astrolab.OnLogs("app_log").
		Where(astrolab.IsNotNull("status")).ErrorRate()))
	wantRows(t, errorRate.Rows, astrolab.Row{"requests": int64(4), "errors": int64(3)})

	breaches := ask(t, client, today(astrolab.From(client.Context()).Security().FailedLogins().
		Threshold(3, "gte").PerMinutes(10)))
	if len(breaches.Rows) != 1 || breaches.Rows[0]["account"] != "a-1" || breaches.Rows[0]["peak"] != int64(3) {
		t.Fatalf("failed logins = %v", breaches.Rows)
	}
}

// One of each thing the builder can express, so a shape the engine refuses cannot hide.
func TestEngineAcceptsWhatTheBuilderWrites(t *testing.T) {
	i := install(t)
	clients := i.both(t)
	at := func(clock string) string { return "2026-01-15T" + clock + "Z" }
	send(t, clients["socket"],
		tracked{"viewed", astrolab.Props{"ts": at("10:00:00"), "user_id": 1, "plan": "pro", "ms": 10, "vip": true}},
		tracked{"viewed", astrolab.Props{"ts": at("10:01:00"), "user_id": 2, "plan": "free", "ms": 30}},
		tracked{"bought", astrolab.Props{"ts": at("10:05:00"), "user_id": 1, "plan": "pro", "amount": 500}},
		tracked{"viewed", astrolab.Props{"ts": time.Now().Add(-10 * time.Minute), "user_id": 3}},
	)

	for transport, client := range clients {
		viewed := func() astrolab.Query { return january(astrolab.New().Events("viewed")) }

		wantRows(t, ask(t, client, viewed().Count("n").Avg("ms", "avg").Min("ms", "min").Max("ms", "max")).Rows,
			astrolab.Row{"n": int64(2), "avg": 20.0, "min": int64(10), "max": int64(30)})
		ask(t, client, viewed().Quantile("ms", 0.5, "p50").CountDistinct("plan", "plans").Weekly().WeekStart("sunday"))
		for _, bucketed := range []astrolab.Query{
			viewed().Count("n").Minutely(), viewed().Count("n").Hourly(), viewed().Count("n").Monthly(),
			viewed().Count("n").Quarterly(), viewed().Count("n").Yearly(),
		} {
			ask(t, client, bucketed)
		}

		filtered := viewed().
			Where(astrolab.Any(astrolab.In("plan", "pro", "gold"), astrolab.Between("ms", 25, 35))).
			Where(astrolab.Not(astrolab.NotIn("plan", "pro", "free"))).
			Where(astrolab.All(astrolab.IsNotNull("user_id"), astrolab.Cmp("plan", "!=", "none"))).
			Count("n")
		wantRows(t, ask(t, client, filtered).Rows, astrolab.Row{"n": int64(2)})
		wantRows(t, ask(t, client, viewed().WhereEq("vip", true).Count("n")).Rows, astrolab.Row{"n": int64(1)})
		wantRows(t, ask(t, client, viewed().WhereCmp("plan", "starts_with", "pr").WhereCmp("plan", "ends_with", "ro").
			WhereCmp("plan", "contains", "r").Where(astrolab.IsNull("absent")).Count("n")).Rows,
			astrolab.Row{"n": int64(1)})
		wantRows(t, ask(t, client, viewed().Count("n").GroupByAs("plan", "tier").
			OrderByNulls("tier", "desc", "last").Limit(1).Offset(1).Cached(60).
			WithLimits(map[string]int64{"timeout_ms": 20000})).Rows,
			astrolab.Row{"tier": "free", "n": int64(1)})

		recent := ask(t, client, astrolab.New().Events("viewed").Count("n").LastDays(1))
		wantRows(t, recent.Rows, astrolab.Row{"n": int64(1)})

		funnel := ask(t, client, january(astrolab.Funnel("viewed", "bought").Identity("user_id").Within("1 day")))
		if len(funnel.Rows) != 2 || funnel.Rows[0]["identities"] != int64(2) || funnel.Rows[1]["identities"] != int64(1) {
			t.Fatalf("funnel = %v", funnel.Rows)
		}
		vip := astrolab.Eq("plan", "pro")
		ask(t, client, january(astrolab.FunnelSteps(
			astrolab.Step{Event: "viewed", Where: &vip}, astrolab.Step{Event: "bought"},
		).Identity("user_id").Within("2 hours").GroupBy("plan")))

		for _, threshold := range []astrolab.Query{
			viewed().Count("n").GroupBy("plan").Threshold(1, "gte").PerHours(1).Tumbling(),
			viewed().Sum("ms", "total").Threshold(10, "gt").PerMinutes(5).Sliding().OrderBy("peak", "desc").Limit(5),
			viewed().Avg("ms", "avg").Threshold(1.5, "gte").PerSeconds(60),
		} {
			if rows := ask(t, client, threshold).Rows; len(rows) == 0 {
				t.Errorf("a threshold found nothing")
			}
		}

		ctx := client.Context()
		for _, filename := range []string{transport + ".csv", transport + ".ndjson"} {
			exported, err := astrolab.From(ctx).Export(ctx, viewed().Count("n"), filename)
			if err != nil {
				t.Fatalf("%s export: %v", transport, err)
			}
			if exported.Meta == nil || exported.Transport != transport {
				t.Fatalf("export = %+v", exported)
			}
			if body := read(t, filepath.Join(i.base, "storage", "astrolab", "exports", filename)); !strings.Contains(body, "2") {
				t.Fatalf("%s holds %q", filename, body)
			}
		}
		_, err := astrolab.From(ctx).Export(ctx, viewed().Count("n"), transport+".csv")
		if !errors.Is(err, &astrolab.EngineError{Code: "export_target_exists"}) {
			t.Fatalf("%s: second export: %v", transport, err)
		}
	}
}

// compact runs astrolab:compact through client and requires it to succeed.
func compact(t *testing.T, client *laraveltest.Client, transport string) *laraveltest.CommandResult {
	t.Helper()
	return client.Command("astrolab:compact").AssertSuccessful().
		AssertErrorOutputContains("compact finished (via " + transport + ").")
}

func (i *installation) parts(t *testing.T) []string {
	t.Helper()
	parts, err := filepath.Glob(filepath.Join(i.base, "storage", "astrolab", "events", "parquet", "dt=*", "*.parquet"))
	if err != nil {
		t.Fatal(err)
	}
	return parts
}

func TestEngineCompactionKeepsTheResults(t *testing.T) {
	for _, transport := range []string{"cli", "socket"} {
		t.Run(transport, func(t *testing.T) {
			i := install(t)
			mode := astrolab.ModeCLI
			if transport == "socket" {
				i.startDaemon(t)
				mode = astrolab.ModeSocket
			}
			client := i.app(t, mode)
			const large = int64(1)<<53 + 1
			send(t, client,
				tracked{"purchase", astrolab.Props{"ts": "2026-01-14T12:00:00Z", "user_id": 1, "city": "Cairo", "amount": large}},
				tracked{"purchase", astrolab.Props{"ts": noon, "user_id": 2, "city": "Giza", "amount": 2}},
				tracked{"purchase", astrolab.Props{"ts": "2026-01-15T13:00:00+02:00", "user_id": 1, "city": "Cairo"}},
			)
			answers := func() [][]astrolab.Row {
				bought := january(astrolab.New().Events("purchase"))
				return [][]astrolab.Row{
					ask(t, client, bought.Count("n").CountDistinct("user_id", "users").Sum("amount", "revenue")).Rows,
					ask(t, client, bought.Count("n").Sum("amount", "revenue").GroupBy("city").Daily().
						Timezone("Africa/Cairo").OrderBy("city", "asc")).Rows,
					ask(t, client, bought.WhereEq("city", "Cairo").Count("n")).Rows,
				}
			}
			before := answers()
			wantRows(t, before[0], astrolab.Row{"n": int64(3), "users": int64(2), "revenue": large + 2})
			if parts := i.parts(t); len(parts) != 0 {
				t.Fatalf("parts before compaction: %v", parts)
			}

			compact(t, client, transport).AssertOutputContains("Compacted 3 rows from 2 raw files into 2 parts (")

			if parts := i.parts(t); len(parts) != 2 {
				t.Fatalf("parts = %v", parts)
			}
			if after := answers(); !reflect.DeepEqual(after, before) {
				t.Fatalf("after compaction %v, before %v", after, before)
			}
			compact(t, client, transport).AssertOutputContains("Nothing to compact.").AssertOutputMissing("Compacted")

			// What arrives later is read beside the compacted part, then compacted too.
			send(t, client, tracked{"purchase", astrolab.Props{"ts": noon, "user_id": 3, "amount": 3}})
			total := january(astrolab.New().Events("purchase").Count("n").Sum("amount", "revenue"))
			want := astrolab.Row{"n": int64(4), "revenue": large + 5}
			wantRows(t, ask(t, client, total).Rows, want)
			compact(t, client, transport).AssertOutputContains("Compacted 1 row from 1 raw file into 1 part (")
			wantRows(t, ask(t, client, total).Rows, want)
		})
	}
}

// The test holds the engine's compaction lock, as a running compaction does.
func TestEngineSaysThatAnotherCompactionIsRunning(t *testing.T) {
	i := install(t)
	clients := i.both(t)
	send(t, clients["cli"], tracked{"signup", astrolab.Props{"ts": noon}})
	checkpoints := filepath.Join(i.base, "storage", "astrolab", "checkpoints")
	if err := os.MkdirAll(checkpoints, 0o750); err != nil {
		t.Fatal(err)
	}
	lock, err := os.OpenFile(filepath.Join(checkpoints, "compact.lock"), os.O_CREATE|os.O_RDWR, 0o640)
	if err != nil {
		t.Fatal(err)
	}
	defer lock.Close()
	if err := syscall.Flock(int(lock.Fd()), syscall.LOCK_EX); err != nil {
		t.Fatal(err)
	}

	for transport, client := range clients {
		result := client.Command("astrolab:compact").AssertFailed().
			AssertErrorOutputContains("Another compaction or prune is running, so this one did nothing")
		if !errors.Is(result.Err, &astrolab.EngineError{Code: astrolab.CodeCompactionLocked}) {
			t.Errorf("%s: %v", transport, result.Err)
		}
	}
	if parts := i.parts(t); len(parts) != 0 {
		t.Fatalf("compacted under a held lock: %v", parts)
	}
}

// Which of two compactions gets there first is not fixed; neither may lose or double an event.
func TestEngineTwoCompactionsAtOnce(t *testing.T) {
	i := install(t)
	clients := i.both(t)
	const total = 3000
	events := make([]tracked, total)
	for n := range events {
		events[n] = tracked{"signup", astrolab.Props{"ts": noon, "amount": 1}}
	}
	send(t, clients["cli"], events...)

	failures := make(chan error, len(clients))
	for _, client := range clients {
		transport := astrolab.From(client.Context()).Transport()
		go func() {
			_, err := transport.Send("compact", nil)
			failures <- err
		}()
	}
	succeeded := 0
	for range clients {
		switch err := <-failures; {
		case err == nil:
			succeeded++
		case !errors.Is(err, &astrolab.EngineError{Code: astrolab.CodeCompactionLocked}):
			t.Errorf("compaction: %v", err)
		}
	}
	if succeeded == 0 {
		t.Fatal("neither compaction ran")
	}
	wantRows(t, ask(t, clients["cli"], january(astrolab.New().Events("signup").Count("n").Sum("amount", "revenue"))).Rows,
		astrolab.Row{"n": int64(total), "revenue": int64(total)})
	if len(i.parts(t)) != 1 {
		t.Fatalf("parts = %v", i.parts(t))
	}
}

func TestEngineAggregateIsNotImplemented(t *testing.T) {
	i := install(t)
	for transport, client := range i.both(t) {
		result := client.Command("astrolab:aggregate").AssertFailed()
		if !errors.Is(result.Err, &astrolab.EngineError{Code: "not_implemented"}) {
			t.Errorf("%s: %v", transport, result.Err)
		}
	}
}

// files is every file of the installation's event store, with its size.
func (i *installation) files(t *testing.T) map[string]int64 {
	t.Helper()
	files := map[string]int64{}
	root := filepath.Join(i.base, "storage", "astrolab")
	err := filepath.WalkDir(filepath.Join(root, "events"), func(path string, entry fs.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		info, err := entry.Info()
		if err == nil {
			files[strings.TrimPrefix(path, root)] = info.Size()
		}
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return files
}

func (i *installation) raw(t *testing.T) []string {
	t.Helper()
	raw, err := filepath.Glob(filepath.Join(i.base, "storage", "astrolab", "events", "raw", "dt=*", "*.ndjson"))
	if err != nil {
		t.Fatal(err)
	}
	return raw
}

func TestEnginePrune(t *testing.T) {
	// Over the socket, over the binary, and in auto mode with no daemon, which falls back to it.
	for _, mode := range []string{astrolab.ModeSocket, astrolab.ModeCLI, astrolab.ModeAuto} {
		t.Run(mode, func(t *testing.T) {
			i := install(t, func(s *astrolab.Settings) {
				s.Storage = map[string]any{"retention_days_raw": 30}
			})
			via := "cli"
			if mode == astrolab.ModeSocket {
				i.startDaemon(t)
				via = "socket"
			}
			client := i.app(t, mode)
			old := time.Now().UTC().AddDate(0, 0, -100).Format(time.RFC3339)
			send(t, client, tracked{"signup", astrolab.Props{"ts": old, "user_id": 1}}, tracked{"signup", nil})
			run := func(line string) *laraveltest.CommandResult {
				return client.Command(line).AssertSuccessful().
					AssertErrorOutputContains("prune finished (via " + via + ").")
			}

			// Nothing is compacted yet, so the old file is kept and said to be.
			run("astrolab:prune").AssertOutputContains("Nothing was deleted.").
				AssertOutputContains("Raw files past retention that were kept: 1 (")
			if raw := i.raw(t); len(raw) != 2 {
				t.Fatalf("raw files = %v", raw)
			}

			compact(t, client, via)
			before := i.files(t)
			run("astrolab:prune --dry-run").AssertOutputContains("Dry run: nothing was deleted.").
				AssertOutputContains("Would delete 1 raw file and 0 parts, freeing ")
			if after := i.files(t); !reflect.DeepEqual(after, before) {
				t.Fatalf("a dry run changed the store: %v, before %v", after, before)
			}

			run("astrolab:prune").AssertOutputContains("Deleted 1 raw file and 0 parts, freeing ").
				AssertOutputMissing("Dry run").AssertOutputMissing("kept")
			if raw := i.raw(t); len(raw) != 1 {
				t.Fatalf("raw files = %v", raw)
			}
			// The compacted copy of what was deleted still answers, beside today's raw event.
			both := astrolab.New().Events("signup").Count("n").
				BetweenTime(time.Now().AddDate(0, 0, -200), time.Now().Add(time.Hour))
			wantRows(t, ask(t, client, both).Rows, astrolab.Row{"n": int64(2)})
		})
	}
}

// The engine refuses to prune by a retention that is not the application's, and deletes nothing:
// here the settings changed after astrolab:install, so the configuration and the daemon are stale.
func TestEnginePruneRefusesAnotherRetention(t *testing.T) {
	i := install(t)
	i.startDaemon(t)
	old := time.Now().UTC().AddDate(0, 0, -100).Format(time.RFC3339)
	send(t, i.app(t, astrolab.ModeCLI), tracked{"signup", astrolab.Props{"ts": old}})
	compact(t, i.app(t, astrolab.ModeCLI), "cli")
	before := i.files(t)

	for _, mode := range []string{astrolab.ModeSocket, astrolab.ModeCLI} {
		client := i.app(t, mode, func(s *astrolab.Settings) {
			s.Storage = map[string]any{"retention_days_raw": 200}
		})
		for _, line := range []string{"astrolab:prune", "astrolab:prune --dry-run"} {
			result := client.Command(line).AssertFailed().AssertErrorOutputContains("Nothing was deleted").
				AssertErrorOutputContains("retention differs from the application's settings")
			if !errors.Is(result.Err, &astrolab.EngineError{Code: astrolab.CodeInvalidRequest}) {
				t.Errorf("%s %s: %v", mode, line, result.Err)
			}
		}
	}
	if after := i.files(t); !reflect.DeepEqual(after, before) {
		t.Fatalf("a refused prune changed the store: %v, before %v", after, before)
	}
}
