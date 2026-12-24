package astrolab_test

import (
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// TestMain doubles as the fake engine binary: re-executing the test binary with
// ASTROLAB_FAKE_ENGINE set gives a real child process to exec, with no shell and no build step.
func TestMain(m *testing.M) {
	if os.Getenv("ASTROLAB_FAKE_ENGINE") != "" {
		fakeEngine()
		return
	}
	os.Exit(m.Run())
}

func fakeEngine() {
	args := os.Args[1:]
	stdin := ""
	if len(args) > 0 && (args[0] == "query" || args[0] == "ingest" || args[0] == "entries") {
		raw, _ := io.ReadAll(os.Stdin)
		stdin = string(raw)
	}
	if path := os.Getenv("ASTROLAB_FAKE_ENGINE_LOG"); path != "" {
		entry, _ := json.Marshal(map[string]any{"argv": args, "stdin": stdin})
		file, err := os.OpenFile(path, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o600)
		if err == nil {
			fmt.Fprintln(file, string(entry))
			file.Close()
		}
	}
	if delay, err := time.ParseDuration(os.Getenv("ASTROLAB_FAKE_ENGINE_DELAY")); err == nil {
		time.Sleep(delay)
	}
	if code := os.Getenv("ASTROLAB_FAKE_ENGINE_ERROR"); code != "" {
		// As the real engine does (engine/src/cli.rs): the envelope goes to STDERR, stdout stays empty.
		fmt.Fprintln(os.Stderr, "astrolab: a log line before the envelope")
		fmt.Fprintf(os.Stderr, `{"protocol_version":1,"ok":false,"error":{"code":%q,"message":"engine said no","details":{"limit":"max_group_cardinality"}}}`+"\n", code)
		os.Exit(1)
	}

	if out := os.Getenv("ASTROLAB_FAKE_ENGINE_OUTPUT"); out != "" {
		fmt.Print(out)
		return
	}

	switch {
	case len(args) == 0:
		os.Exit(2)
	case args[0] == "version":
		fmt.Print(`{"version":"0.1.0"}`)
	case args[0] == "query":
		fmt.Printf(`{"rows":[{"city":"Cairo","amount_sum":"9007199254740993"}],"meta":{"spec_version":"1.0","echo_bytes":%d}}`, len(stdin))
	case args[0] == "ingest":
		fmt.Printf(`{"accepted":%d}`, strings.Count(stdin, "\n"))
	case args[0] == "compact", args[0] == "aggregate", args[0] == "prune":
		fmt.Printf(`{"done":%q}`, args[0])
	default:
		os.Exit(2)
	}
}

// --- a fake daemon -----------------------------------------------------------------------------

type fakeDaemon struct {
	path     string
	listener net.Listener
	requests chan map[string]any
}

// startDaemon listens on a short socket path and answers each connection with reply(request).
func startDaemon(t *testing.T, reply func(request map[string]any) []byte) *fakeDaemon {
	t.Helper()
	// Short path: sun_path is 108 bytes, and a long TMPDIR plus a test name overflows it.
	dir, err := os.MkdirTemp("", "ast")
	if err != nil {
		t.Fatalf("temp dir: %v", err)
	}
	t.Cleanup(func() { os.RemoveAll(dir) })

	path := filepath.Join(dir, "d.sock")
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	d := &fakeDaemon{path: path, listener: listener, requests: make(chan map[string]any, 8)}
	t.Cleanup(func() { listener.Close() })

	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			go func() {
				defer conn.Close()
				header := make([]byte, 4)
				if _, err := io.ReadFull(conn, header); err != nil {
					return
				}
				body := make([]byte, binary.BigEndian.Uint32(header))
				if _, err := io.ReadFull(conn, body); err != nil {
					return
				}
				var request map[string]any
				_ = json.Unmarshal(body, &request)
				select {
				case d.requests <- request:
				default:
				}
				response := reply(request)
				if response == nil {
					return // close without answering
				}
				conn.Write(response)
			}()
		}
	}()
	return d
}

func okFrame(t *testing.T, request map[string]any, result map[string]any) []byte {
	t.Helper()
	body, err := json.Marshal(map[string]any{"ok": true, "id": request["id"], "result": result})
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	return astrolab.Frame(body)
}

// --- protocol ----------------------------------------------------------------------------------

func TestEncodeRequestShape(t *testing.T) {
	body, err := astrolab.EncodeRequest("query", nil, "abc123")
	if err != nil {
		t.Fatalf("EncodeRequest: %v", err)
	}
	var request map[string]any
	if err := json.Unmarshal(body, &request); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if request["protocol_version"] != float64(astrolab.ProtocolVersion) {
		t.Errorf("protocol_version = %v, want %d", request["protocol_version"], astrolab.ProtocolVersion)
	}
	if request["op"] != "query" || request["id"] != "abc123" {
		t.Errorf("op/id wrong: %v", request)
	}
	// An empty payload is an empty OBJECT, not null and not an array: the daemon's own enum
	// expects an object there.
	if _, ok := request["payload"].(map[string]any); !ok {
		t.Errorf("payload = %#v, want an object", request["payload"])
	}

	frame := astrolab.Frame(body)
	if got := binary.BigEndian.Uint32(frame[:4]); int(got) != len(body) {
		t.Errorf("frame length prefix = %d, want %d", got, len(body))
	}
}

func TestUnknownOpNeverReachesTheWire(t *testing.T) {
	if _, err := astrolab.EncodeRequest("drop_everything", nil, "id"); err == nil {
		t.Fatal("an op outside the closed set was encoded")
	}
}

func TestOversizedRequestIsRefusedBeforeConnecting(t *testing.T) {
	// The socket path does not exist. A RequestTooLargeError proves the cap was applied before
	// anything was dialled; an UnavailableError would mean the order is wrong.
	transport := astrolab.NewSocketTransport("/nonexistent/astrolab.sock")
	payload := map[string]any{"blob": strings.Repeat("x", astrolab.MaxRequestBytes)}
	_, err := transport.Send("ingest", payload)
	var tooLarge *astrolab.RequestTooLargeError
	if !errors.As(err, &tooLarge) {
		t.Fatalf("err = %#v, want *RequestTooLargeError", err)
	}
}

// --- socket transport --------------------------------------------------------------------------

func TestSocketRoundTrip(t *testing.T) {
	daemon := startDaemon(t, func(request map[string]any) []byte {
		return okFrame(t, request, map[string]any{"rows": []any{}, "meta": map[string]any{}})
	})
	response, err := astrolab.NewSocketTransport(daemon.path).Send("query", map[string]any{"spec_version": "1.0"})
	if err != nil {
		t.Fatalf("Send: %v", err)
	}
	if response.Transport != "socket" {
		t.Errorf("transport = %q, want socket", response.Transport)
	}
	request := <-daemon.requests
	if request["op"] != "query" {
		t.Errorf("op = %v", request["op"])
	}
}

func TestSocketRejectsAMismatchedID(t *testing.T) {
	// A reply carrying someone else's id must never be read as this request's answer.
	daemon := startDaemon(t, func(request map[string]any) []byte {
		body, _ := json.Marshal(map[string]any{"ok": true, "id": "not-the-id", "result": map[string]any{}})
		return astrolab.Frame(body)
	})
	_, err := astrolab.NewSocketTransport(daemon.path).Send("ping", nil)
	var protocolErr *astrolab.ProtocolError
	if !errors.As(err, &protocolErr) {
		t.Fatalf("err = %#v, want *ProtocolError", err)
	}
}

func TestSocketRefusesAnAnnouncedBodyOverTheCap(t *testing.T) {
	// The announced length is huge but no body follows. Erroring without reading proves the
	// length check happens first; otherwise this test would block until the deadline.
	daemon := startDaemon(t, func(request map[string]any) []byte {
		header := make([]byte, 4)
		binary.BigEndian.PutUint32(header, 64*1024*1024)
		return header
	})
	transport := astrolab.NewSocketTransport(daemon.path)
	transport.MaxResponseBytes = 1 << 20
	_, err := transport.Send("query", map[string]any{"spec_version": "1.0"})
	var tooLarge *astrolab.ResultTooLargeError
	if !errors.As(err, &tooLarge) {
		t.Fatalf("err = %#v, want *ResultTooLargeError", err)
	}
	if tooLarge.Announced != 64*1024*1024 {
		t.Errorf("announced = %d", tooLarge.Announced)
	}
}

func TestSocketMapsAnEngineErrorByCode(t *testing.T) {
	daemon := startDaemon(t, func(request map[string]any) []byte {
		body, _ := json.Marshal(map[string]any{
			"ok": false, "id": request["id"],
			"error": map[string]any{"code": astrolab.CodeTooBusy, "message": "all slots taken", "details": map[string]any{}},
		})
		return astrolab.Frame(body)
	})
	_, err := astrolab.NewSocketTransport(daemon.path).Send("query", map[string]any{"spec_version": "1.0"})
	if !errors.Is(err, &astrolab.EngineError{Code: astrolab.CodeTooBusy}) {
		t.Fatalf("err = %#v, want too_busy", err)
	}
	var engineErr *astrolab.EngineError
	if errors.As(err, &engineErr) && engineErr.Message != "all slots taken" {
		t.Errorf("message = %q", engineErr.Message)
	}
}

func TestSocketReportsAnAbsentDaemonAsUnavailable(t *testing.T) {
	dir, err := os.MkdirTemp("", "ast")
	if err != nil {
		t.Fatalf("temp dir: %v", err)
	}
	t.Cleanup(func() { os.RemoveAll(dir) })
	_, err = astrolab.NewSocketTransport(filepath.Join(dir, "none.sock")).Send("ping", nil)
	var unavailable *astrolab.UnavailableError
	if !errors.As(err, &unavailable) {
		t.Fatalf("err = %#v, want *UnavailableError", err)
	}
	if unavailable.RequestMayHaveBeenDelivered {
		t.Error("nothing was written, so the request cannot have been delivered")
	}
}

// --- CLI transport -----------------------------------------------------------------------------

func fakeBinary(t *testing.T) (binary string, logPath string) {
	t.Helper()
	dir, err := os.MkdirTemp("", "ast")
	if err != nil {
		t.Fatalf("temp dir: %v", err)
	}
	t.Cleanup(func() { os.RemoveAll(dir) })
	logPath = filepath.Join(dir, "calls.log")
	t.Setenv("ASTROLAB_FAKE_ENGINE", "1")
	t.Setenv("ASTROLAB_FAKE_ENGINE_LOG", logPath)
	return os.Args[0], logPath
}

type call struct {
	Argv  []string `json:"argv"`
	Stdin string   `json:"stdin"`
}

func readCalls(t *testing.T, path string) []call {
	t.Helper()
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read log: %v", err)
	}
	var calls []call
	for _, line := range strings.Split(strings.TrimSpace(string(raw)), "\n") {
		if line == "" {
			continue
		}
		var c call
		if err := json.Unmarshal([]byte(line), &c); err != nil {
			t.Fatalf("parse log line: %v", err)
		}
		calls = append(calls, c)
	}
	return calls
}

func TestCLISendsTheSpecOnStdinAndNeverOnArgv(t *testing.T) {
	binary, logPath := fakeBinary(t)
	spec, err := astrolab.New().Events("order_paid").Sum("amount", "revenue").LastDays(7).Spec()
	if err != nil {
		t.Fatalf("Spec: %v", err)
	}

	response, err := astrolab.NewCLITransport(binary).Send("query", spec)
	if err != nil {
		t.Fatalf("Send: %v", err)
	}
	if response.Transport != "cli" {
		t.Errorf("transport = %q, want cli", response.Transport)
	}

	calls := readCalls(t, logPath)
	if len(calls) != 1 {
		t.Fatalf("calls = %d, want 1", len(calls))
	}
	if got := strings.Join(calls[0].Argv, " "); got != "query --format json" {
		t.Errorf("argv = %q", got)
	}
	if !strings.Contains(calls[0].Stdin, "order_paid") {
		t.Error("the spec did not travel on stdin")
	}
	if strings.Contains(strings.Join(calls[0].Argv, " "), "order_paid") {
		t.Error("the spec appeared on argv, where ps and audit logs can read it")
	}
}

func TestCLINamesTheConfigFileOnlyWhenItExists(t *testing.T) {
	binary, logPath := fakeBinary(t)
	dir := filepath.Dir(logPath)
	config := filepath.Join(dir, "astrolab.toml")
	if err := os.WriteFile(config, []byte("[limits]\n"), 0o600); err != nil {
		t.Fatalf("write config: %v", err)
	}

	withConfig := astrolab.NewCLITransport(binary)
	withConfig.ConfigPath = config
	if _, err := withConfig.Send("compact", nil); err != nil {
		t.Fatalf("Send: %v", err)
	}

	missing := astrolab.NewCLITransport(binary)
	missing.ConfigPath = filepath.Join(dir, "absent.toml")
	if _, err := missing.Send("compact", nil); err != nil {
		t.Fatalf("Send: %v", err)
	}

	calls := readCalls(t, logPath)
	if got := strings.Join(calls[0].Argv, " "); got != "compact --config "+config {
		t.Errorf("argv = %q, want the flag after the subcommand", got)
	}
	// An explicit path the engine cannot read is a hard error there, so a missing file means no
	// flag at all rather than every call failing.
	if got := strings.Join(calls[1].Argv, " "); got != "compact" {
		t.Errorf("argv = %q, want no --config", got)
	}
}

func TestCLISendsAnIngestBatchAsNDJSONOneProcessPerFlush(t *testing.T) {
	binary, logPath := fakeBinary(t)
	events := []map[string]any{
		{"event": "a", "ts": "2026-12-04T00:00:00Z"},
		{"event": "b", "ts": "2026-12-04T00:00:01Z"},
	}
	if _, err := astrolab.NewCLITransport(binary).Send("ingest", map[string]any{"events": events}); err != nil {
		t.Fatalf("Send: %v", err)
	}
	calls := readCalls(t, logPath)
	if len(calls) != 1 {
		t.Fatalf("calls = %d, want one process per flush", len(calls))
	}
	lines := strings.Split(strings.TrimSpace(calls[0].Stdin), "\n")
	if len(lines) != 2 {
		t.Fatalf("lines = %d, want 2", len(lines))
	}
	for _, line := range lines {
		var event map[string]any
		if err := json.Unmarshal([]byte(line), &event); err != nil {
			t.Errorf("line is not JSON: %q", line)
		}
	}
}

func TestCLIKeepsHostileCharactersInert(t *testing.T) {
	binary, logPath := fakeBinary(t)
	marker := filepath.Join(filepath.Dir(logPath), "PWNED")
	spec, err := astrolab.New().
		WhereEq("city", "'; touch "+marker+"; $(touch "+marker+") `touch "+marker+"`").
		Count("hits").LastDays(1).Spec()
	if err != nil {
		t.Fatalf("Spec: %v", err)
	}
	if _, err := astrolab.NewCLITransport(binary).Send("query", spec); err != nil {
		t.Fatalf("Send: %v", err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("a shell interpreted the spec: the marker file exists")
	}
	calls := readCalls(t, logPath)
	if strings.Contains(strings.Join(calls[0].Argv, " "), "touch") {
		t.Error("the filter value reached argv")
	}
}

func TestCLIMapsAnEngineErrorEvenOnANonZeroExit(t *testing.T) {
	binary, _ := fakeBinary(t)
	t.Setenv("ASTROLAB_FAKE_ENGINE_ERROR", astrolab.CodeLimitExceeded)
	spec, _ := astrolab.New().Count("hits").LastDays(1).Spec()
	_, err := astrolab.NewCLITransport(binary).Send("query", spec)
	if !errors.Is(err, &astrolab.EngineError{Code: astrolab.CodeLimitExceeded}) {
		t.Fatalf("err = %#v, want limit_exceeded", err)
	}
}

func TestCLIReportsAMissingBinary(t *testing.T) {
	_, err := astrolab.NewCLITransport("/nonexistent/astrolab").Send("ping", nil)
	var unavailable *astrolab.UnavailableError
	if !errors.As(err, &unavailable) {
		t.Fatalf("err = %#v, want *UnavailableError", err)
	}
}

// --- auto transport ---------------------------------------------------------------------------

type stubTransport struct {
	response *astrolab.Response
	err      error
	calls    int
}

func (s *stubTransport) Send(op string, payload map[string]any) (*astrolab.Response, error) {
	s.calls++
	if s.err != nil {
		return nil, s.err
	}
	return s.response, nil
}

type stubLogger struct{ lines []string }

func (l *stubLogger) Printf(format string, v ...any) {
	l.lines = append(l.lines, fmt.Sprintf(format, v...))
}

func TestAutoFallsBackAndSaysSo(t *testing.T) {
	socket := &stubTransport{err: &astrolab.UnavailableError{Message: "socket missing"}}
	cli := &stubTransport{response: &astrolab.Response{Result: map[string]any{}, Transport: "cli"}}
	logger := &stubLogger{}

	response, err := (&astrolab.AutoTransport{Socket: socket, CLI: cli, Log: logger}).Send("query", nil)
	if err != nil {
		t.Fatalf("Send: %v", err)
	}
	if response.FallbackReason != "socket missing" {
		t.Errorf("FallbackReason = %q; a hidden fallback is the bug this field exists to prevent", response.FallbackReason)
	}
	if len(logger.lines) != 1 {
		t.Errorf("logged %d lines, want 1", len(logger.lines))
	}
}

func TestAutoDoesNotRetryANonIdempotentOpThatMayHaveLanded(t *testing.T) {
	socket := &stubTransport{err: &astrolab.UnavailableError{
		Message: "connection lost mid-write", RequestMayHaveBeenDelivered: true,
	}}
	cli := &stubTransport{response: &astrolab.Response{Transport: "cli"}}

	_, err := (&astrolab.AutoTransport{Socket: socket, CLI: cli}).Send("ingest", map[string]any{"events": []map[string]any{}})
	if err == nil {
		t.Fatal("ingest was retried after a partial write; events would be duplicated")
	}
	if cli.calls != 0 {
		t.Errorf("CLI was called %d times, want 0", cli.calls)
	}
}

func TestAutoRetriesAnIdempotentOpAfterAPartialWrite(t *testing.T) {
	socket := &stubTransport{err: &astrolab.UnavailableError{
		Message: "connection lost mid-write", RequestMayHaveBeenDelivered: true,
	}}
	cli := &stubTransport{response: &astrolab.Response{Transport: "cli"}}

	if _, err := (&astrolab.AutoTransport{Socket: socket, CLI: cli}).Send("query", nil); err != nil {
		t.Fatalf("Send: %v", err)
	}
	if cli.calls != 1 {
		t.Errorf("CLI was called %d times, want 1", cli.calls)
	}
}

func TestAutoDoesNotRetryARealEngineAnswer(t *testing.T) {
	// A limit, a timeout or a bad spec IS the answer. Asking the CLI the same question would
	// only double the work and report the same error later.
	socket := &stubTransport{err: &astrolab.EngineError{Code: astrolab.CodeLimitExceeded, Message: "too many groups"}}
	cli := &stubTransport{response: &astrolab.Response{Transport: "cli"}}

	_, err := (&astrolab.AutoTransport{Socket: socket, CLI: cli}).Send("query", nil)
	if !errors.Is(err, &astrolab.EngineError{Code: astrolab.CodeLimitExceeded}) {
		t.Fatalf("err = %#v", err)
	}
	if cli.calls != 0 {
		t.Errorf("CLI was called %d times, want 0", cli.calls)
	}
}

func TestAutoNamesBothFailures(t *testing.T) {
	socket := &stubTransport{err: &astrolab.UnavailableError{Message: "socket missing"}}
	cli := &stubTransport{err: &astrolab.UnavailableError{Message: "binary missing"}}

	_, err := (&astrolab.AutoTransport{Socket: socket, CLI: cli}).Send("ping", nil)
	if err == nil || !strings.Contains(err.Error(), "socket missing") || !strings.Contains(err.Error(), "binary missing") {
		t.Fatalf("err = %v, want both causes named", err)
	}
}

func TestAutoKeepsTheCLIsDeliveryUncertainty(t *testing.T) {
	// The daemon never got the batch, but the CLI may have applied it before failing.
	socket := &stubTransport{err: &astrolab.UnavailableError{Message: "socket missing"}}
	cli := &stubTransport{err: &astrolab.UnavailableError{Message: "timeout", RequestMayHaveBeenDelivered: true}}

	_, err := (&astrolab.AutoTransport{Socket: socket, CLI: cli}).Send("ingest", nil)
	var unavailable *astrolab.UnavailableError
	if !errors.As(err, &unavailable) || !unavailable.RequestMayHaveBeenDelivered {
		t.Fatalf("err = %#v, want RequestMayHaveBeenDelivered", err)
	}
}
