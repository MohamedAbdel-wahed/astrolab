package astrolab_test

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"
	"time"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

const oneRow = `{"rows":[{"revenue":"45075"}],"meta":{"columns":[{"name":"revenue","type":"money","currency":"EGP","scale":2}],"rows_scanned":3,"skipped_lines":0,"duration_ms":1}}`

type sent struct {
	op      string
	payload map[string]any
}

// recordingTransport answers every request with one canned response.
type recordingTransport struct {
	calls    []sent
	response *astrolab.Response
	err      error
}

func (r *recordingTransport) Send(op string, payload map[string]any) (*astrolab.Response, error) {
	r.calls = append(r.calls, sent{op, payload})
	return r.response, r.err
}

func answering(t *testing.T, result string) *recordingTransport {
	t.Helper()
	body := []byte(`{"ok":true,"result":` + result + `}`)
	parsed, err := astrolab.ParseEnvelope(body, "")
	if err != nil {
		t.Fatalf("ParseEnvelope: %v", err)
	}
	return &recordingTransport{response: &astrolab.Response{Result: parsed, Transport: "socket"}}
}

func clientFor(t *testing.T, config astrolab.Config) *astrolab.Client {
	t.Helper()
	client, err := astrolab.NewClient(config)
	if err != nil {
		t.Fatalf("NewClient: %v", err)
	}
	return client
}

func revenue() astrolab.Query {
	return astrolab.New().Events("order_paid").Sum("amount", "revenue").LastDays(7)
}

func cancelled() context.Context {
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	return ctx
}

type logLines struct{ n int }

func (l *logLines) Printf(string, ...any) { l.n++ }

// --- configuration -----------------------------------------------------------------------------

func TestNewClientRefusesAnIncompleteConfig(t *testing.T) {
	cases := []struct {
		name   string
		config astrolab.Config
		key    string
	}{
		{"unknown mode", astrolab.Config{Mode: "tcp", Socket: "/s", Binary: "/b"}, "mode"},
		{"socket without socket", astrolab.Config{Mode: astrolab.ModeSocket, Binary: "/b"}, "socket"},
		{"cli without binary", astrolab.Config{Mode: astrolab.ModeCLI, Socket: "/s"}, "binary"},
		{"auto without socket", astrolab.Config{Binary: "/b"}, "socket"},
		{"auto without binary", astrolab.Config{Mode: astrolab.ModeAuto, Socket: "/s"}, "binary"},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			client, err := astrolab.NewClient(c.config)
			var configErr *astrolab.ConfigError
			if !errors.As(err, &configErr) || client != nil {
				t.Fatalf("NewClient = %v, %#v; want nil and *ConfigError", client, err)
			}
			if configErr.Code != astrolab.CodeConfiguration || configErr.Key != c.key {
				t.Errorf("code/key = %q/%q, want %q/%q", configErr.Code, configErr.Key, astrolab.CodeConfiguration, c.key)
			}
			if strings.Contains(configErr.Message, "/") {
				t.Errorf("message quotes a path: %q", configErr.Message)
			}
		})
	}
}

// --- composing the transports ------------------------------------------------------------------

func get(t *testing.T, client *astrolab.Client) *astrolab.Result {
	t.Helper()
	result, err := client.Get(context.Background(), revenue())
	if err != nil {
		t.Fatalf("Get: %v", err)
	}
	return result
}

func TestSocketModeTalksToTheDaemon(t *testing.T) {
	daemon := startDaemon(t, func(request map[string]any) []byte {
		return okFrame(t, request, map[string]any{"rows": []any{}, "meta": map[string]any{
			"columns": []any{}, "rows_scanned": 0, "skipped_lines": 0, "duration_ms": 0,
		}})
	})
	result := get(t, clientFor(t, astrolab.Config{Mode: astrolab.ModeSocket, Socket: daemon.path}))
	if result.Meta.Transport != "socket" {
		t.Errorf("transport = %q, want socket", result.Meta.Transport)
	}
}

func TestSocketTimeoutIsApplied(t *testing.T) {
	release := make(chan struct{})
	daemon := startDaemon(t, func(map[string]any) []byte { <-release; return nil })
	defer close(release)
	client := clientFor(t, astrolab.Config{Mode: astrolab.ModeSocket, Socket: daemon.path, Timeout: 20 * time.Millisecond})

	start := time.Now()
	_, err := client.Get(context.Background(), revenue())
	var unavailable *astrolab.UnavailableError
	if !errors.As(err, &unavailable) {
		t.Fatalf("err = %#v, want *UnavailableError", err)
	}
	if elapsed := time.Since(start); elapsed > 3*time.Second {
		t.Errorf("took %v; the default timeout was used, not the configured one", elapsed)
	}
}

func TestCLIModeRunsTheBinaryWithTheEngineConfig(t *testing.T) {
	binary, logPath := fakeBinary(t)
	t.Setenv("ASTROLAB_FAKE_ENGINE_OUTPUT", oneRow)
	engineConfig := filepath.Join(t.TempDir(), "astrolab.toml")
	if err := os.WriteFile(engineConfig, nil, 0o600); err != nil {
		t.Fatalf("write: %v", err)
	}

	result := get(t, clientFor(t, astrolab.Config{Mode: astrolab.ModeCLI, Binary: binary, EngineConfig: engineConfig}))
	if result.Meta.Transport != "cli" || result.Rows[0]["revenue"] != int64(45075) {
		t.Errorf("transport/rows = %q %v", result.Meta.Transport, result.Rows)
	}
	argv := readCalls(t, logPath)[0].Argv
	if i := slices.Index(argv, "--config"); i < 0 || argv[i+1] != engineConfig {
		t.Errorf("argv = %v, want --config and the engine config", argv)
	}
}

func TestCLITimeoutIsApplied(t *testing.T) {
	binary, _ := fakeBinary(t)
	t.Setenv("ASTROLAB_FAKE_ENGINE_OUTPUT", oneRow)
	client := clientFor(t, astrolab.Config{Mode: astrolab.ModeCLI, Binary: binary, Timeout: time.Nanosecond})

	_, err := client.Get(context.Background(), revenue())
	var unavailable *astrolab.UnavailableError
	if !errors.As(err, &unavailable) {
		t.Fatalf("err = %#v, want *UnavailableError", err)
	}
}

func TestAutoModeFallsBackReportsItAndLogs(t *testing.T) {
	binary, _ := fakeBinary(t)
	t.Setenv("ASTROLAB_FAKE_ENGINE_OUTPUT", oneRow)
	log := &logLines{}
	client := clientFor(t, astrolab.Config{Socket: filepath.Join(t.TempDir(), "none.sock"), Binary: binary, Log: log})

	result := get(t, client)
	if result.Meta.Transport != "cli" || result.Meta.FallbackReason == "" {
		t.Errorf("transport/reason = %q/%q, want a reported CLI fallback", result.Meta.Transport, result.Meta.FallbackReason)
	}
	if log.n != 1 {
		t.Errorf("logged %d lines, want 1", log.n)
	}
}

// --- Get ---------------------------------------------------------------------------------------

func TestGetSendsTheSpecAndDecodes(t *testing.T) {
	transport := answering(t, oneRow)
	client := clientFor(t, astrolab.Config{Transport: transport})
	query := revenue()

	result := get(t, client)
	want, err := query.Spec()
	if err != nil {
		t.Fatalf("Spec: %v", err)
	}
	if len(transport.calls) != 1 || transport.calls[0].op != "query" || !reflect.DeepEqual(transport.calls[0].payload, want) {
		t.Errorf("calls = %#v, want one query with the spec", transport.calls)
	}
	if result.Rows[0]["revenue"] != int64(45075) || result.Meta.RowsScanned != 3 {
		t.Errorf("result = %#v", result)
	}
}

func TestGetSendsNothingItShouldNot(t *testing.T) {
	cases := []struct {
		name  string
		ctx   context.Context
		query astrolab.Query
		check func(error) bool
	}{
		{"cancelled", cancelled(), revenue(), func(err error) bool { return errors.Is(err, context.Canceled) }},
		{"invalid spec", context.Background(), astrolab.New(), isSpecError},
		{"export query", context.Background(), revenue().ExportAs("r.csv"), isSpecError},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			transport := answering(t, oneRow)
			_, err := clientFor(t, astrolab.Config{Transport: transport}).Get(c.ctx, c.query)
			if !c.check(err) {
				t.Errorf("err = %#v", err)
			}
			if len(transport.calls) != 0 {
				t.Errorf("sent %d requests, want none", len(transport.calls))
			}
		})
	}
}

func isSpecError(err error) bool {
	var specErr *astrolab.SpecError
	return errors.As(err, &specErr)
}

func TestGetPassesEngineAndDecodeErrorsThrough(t *testing.T) {
	failing := &recordingTransport{err: &astrolab.EngineError{Code: astrolab.CodeTooBusy, Message: "busy"}}
	_, err := clientFor(t, astrolab.Config{Transport: failing}).Get(context.Background(), revenue())
	if !errors.Is(err, &astrolab.EngineError{Code: astrolab.CodeTooBusy}) {
		t.Errorf("err = %#v, want too_busy", err)
	}

	_, err = clientFor(t, astrolab.Config{Transport: answering(t, `{"rows":[]}`)}).Get(context.Background(), revenue())
	var decodeErr *astrolab.ResultDecodeError
	if !errors.As(err, &decodeErr) {
		t.Errorf("err = %#v, want *ResultDecodeError", err)
	}
}

// --- Export ------------------------------------------------------------------------------------

func TestExportSendsTheOutputAndTypesTheAnswer(t *testing.T) {
	transport := answering(t, `{"bytes":12,"meta":{"columns":[],"rows_scanned":9,"skipped_lines":0,"duration_ms":2}}`)
	transport.response.FallbackReason = "daemon away"
	client := clientFor(t, astrolab.Config{Transport: transport})

	exported, err := client.Export(context.Background(), revenue(), "revenue.csv")
	if err != nil {
		t.Fatalf("Export: %v", err)
	}
	if len(transport.calls) != 1 || transport.calls[0].op != "export" {
		t.Fatalf("calls = %#v, want one export", transport.calls)
	}
	wantOutput := map[string]any{"format": "csv", "filename": "revenue.csv"}
	if got := transport.calls[0].payload["output"]; !reflect.DeepEqual(got, wantOutput) {
		t.Errorf("output = %#v", got)
	}
	if exported.Filename != "revenue.csv" || exported.Format != "csv" || exported.Details["bytes"] == nil {
		t.Errorf("result = %#v", exported)
	}
	if exported.Meta == nil || exported.Meta.RowsScanned != 9 || exported.Meta.Transport != "socket" ||
		exported.Meta.FallbackReason != "daemon away" || len(exported.Meta.Warnings) != 1 {
		t.Errorf("meta = %#v", exported.Meta)
	}
	if exported.Transport != "socket" || exported.FallbackReason != "daemon away" {
		t.Errorf("transport/reason = %q/%q", exported.Transport, exported.FallbackReason)
	}
}

func TestExportWithoutMetaStillReportsTheFallback(t *testing.T) {
	transport := answering(t, `{}`)
	transport.response.FallbackReason = "daemon away"
	exported, err := clientFor(t, astrolab.Config{Transport: transport}).Export(context.Background(), revenue(), "r.ndjson")
	if err != nil {
		t.Fatalf("Export: %v", err)
	}
	if exported.Meta != nil || exported.Format != "ndjson" || exported.FallbackReason != "daemon away" {
		t.Errorf("result = %#v", exported)
	}
}

func TestExportWithAnEmptyFilenameKeepsTheQueryOutput(t *testing.T) {
	transport := answering(t, `{}`)
	query := revenue().Export(astrolab.Output{Filename: "r.csv", Compression: "gzip", Overwrite: true})
	exported, err := clientFor(t, astrolab.Config{Transport: transport}).Export(context.Background(), query, "")
	if err != nil {
		t.Fatalf("Export: %v", err)
	}
	want := map[string]any{"format": "csv", "filename": "r.csv", "compression": "gzip", "overwrite": true}
	if got := transport.calls[0].payload["output"]; !reflect.DeepEqual(got, want) || exported.Filename != "r.csv" {
		t.Errorf("output = %#v, filename = %q", got, exported.Filename)
	}
}

func TestExportRefusals(t *testing.T) {
	cases := []struct {
		name     string
		ctx      context.Context
		filename string
		check    func(error) bool
	}{
		{"cancelled", cancelled(), "r.csv", func(err error) bool { return errors.Is(err, context.Canceled) }},
		{"a path", context.Background(), "../r.csv", isSpecError},
		{"no name and no output", context.Background(), "", isSpecError},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			transport := answering(t, `{}`)
			exported, err := clientFor(t, astrolab.Config{Transport: transport}).Export(c.ctx, revenue(), c.filename)
			if !c.check(err) || exported != nil {
				t.Errorf("Export = %#v, %#v", exported, err)
			}
			if len(transport.calls) != 0 {
				t.Errorf("sent %d requests, want none", len(transport.calls))
			}
		})
	}
}

func TestExportRefusesMalformedMetaAndPassesErrorsThrough(t *testing.T) {
	for _, result := range []string{`{"meta":{"rows_scanned":1}}`, `{"meta":"nope"}`} {
		_, err := clientFor(t, astrolab.Config{Transport: answering(t, result)}).Export(context.Background(), revenue(), "r.csv")
		var decodeErr *astrolab.ResultDecodeError
		if !errors.As(err, &decodeErr) {
			t.Errorf("%s: err = %#v, want *ResultDecodeError", result, err)
		}
	}
	failing := &recordingTransport{err: &astrolab.EngineError{Code: astrolab.CodePathRefused}}
	_, err := clientFor(t, astrolab.Config{Transport: failing}).Export(context.Background(), revenue(), "r.csv")
	if !errors.Is(err, &astrolab.EngineError{Code: astrolab.CodePathRefused}) {
		t.Errorf("err = %#v, want path_refused", err)
	}
}

func TestClientExposesItsTransport(t *testing.T) {
	transport := &recordingTransport{}
	if got := clientFor(t, astrolab.Config{Transport: transport}).Transport(); got != transport {
		t.Errorf("Transport() = %#v, want the configured one", got)
	}
}

func TestConnectTimeoutAndResponseCapReachTheTransports(t *testing.T) {
	config := astrolab.Config{
		Socket: "/s", Binary: "/b", ConnectTimeout: 40 * time.Millisecond, MaxResponseBytes: 1234,
	}
	auto, ok := clientFor(t, config).Transport().(*astrolab.AutoTransport)
	if !ok {
		t.Fatalf("auto mode built %T", clientFor(t, config).Transport())
	}
	socket, cli := auto.Socket.(*astrolab.SocketTransport), auto.CLI.(*astrolab.CLITransport)
	if socket.ConnectTimeout != 40*time.Millisecond || socket.MaxResponseBytes != 1234 || cli.MaxResponseBytes != 1234 {
		t.Errorf("connect/socket cap/cli cap = %v/%d/%d", socket.ConnectTimeout, socket.MaxResponseBytes, cli.MaxResponseBytes)
	}

	config.ConnectTimeout, config.MaxResponseBytes = 0, 0
	auto = clientFor(t, config).Transport().(*astrolab.AutoTransport)
	socket = auto.Socket.(*astrolab.SocketTransport)
	if socket.ConnectTimeout != 250*time.Millisecond || socket.MaxResponseBytes != astrolab.DefaultMaxResponseBytes {
		t.Errorf("zero must keep the defaults: %v/%d", socket.ConnectTimeout, socket.MaxResponseBytes)
	}
}
