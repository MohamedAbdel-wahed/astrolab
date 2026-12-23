package astrolab_test

import (
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	laravel "go.laravel.com"
	"go.laravel.com/laraveltest"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

var dryRun = map[string]any{"dry_run": true}

// The binary takes the dry run as a flag: a payload it dropped would delete for real.
func TestCLIPassesADryRunToTheBinary(t *testing.T) {
	binary, logPath := fakeBinary(t)
	cli := astrolab.NewCLITransport(binary)
	cli.ConfigPath = filepath.Join(filepath.Dir(logPath), "astrolab.toml")
	if err := os.WriteFile(cli.ConfigPath, nil, 0o600); err != nil {
		t.Fatal(err)
	}

	for _, payload := range []map[string]any{dryRun, {}, nil, {"dry_run": false}} {
		if _, err := cli.Send("prune", payload); err != nil {
			t.Fatalf("%v: %v", payload, err)
		}
	}

	var argv []string
	for _, c := range readCalls(t, logPath) {
		argv = append(argv, strings.Join(c.Argv, " "))
	}
	real := "prune --config " + cli.ConfigPath
	if want := []string{real + " --dry-run", real, real, real}; !reflect.DeepEqual(argv, want) {
		t.Fatalf("argv = %q, want %q", argv, want)
	}
}

// Anything that might have meant a dry run is refused, never run as a deletion.
func TestCLIRefusesAPrunePayloadItCannotPassOn(t *testing.T) {
	binary, logPath := fakeBinary(t)
	for _, payload := range []map[string]any{
		{"dry_run": "true"}, {"dry_run": 1}, {"dry_run": nil}, {"dryRun": true}, {"dry_run": true, "force": true},
	} {
		if _, err := astrolab.NewCLITransport(binary).Send("prune", payload); err == nil {
			t.Errorf("%v was run", payload)
		}
	}
	if _, err := os.Stat(logPath); err == nil {
		t.Fatalf("the binary ran: %v", readCalls(t, logPath))
	}
}

func TestSocketAndTheFallbackKeepADryRun(t *testing.T) {
	binary, logPath := fakeBinary(t)
	daemon := startDaemon(t, func(request map[string]any) []byte {
		return okFrame(t, request, map[string]any{})
	})
	auto := &astrolab.AutoTransport{Socket: astrolab.NewSocketTransport(daemon.path), CLI: astrolab.NewCLITransport(binary)}
	if _, err := auto.Send("prune", dryRun); err != nil {
		t.Fatal(err)
	}
	if got := (<-daemon.requests)["payload"]; !reflect.DeepEqual(got, map[string]any{"dry_run": true}) {
		t.Fatalf("the daemon got %v", got)
	}

	auto.Socket = astrolab.NewSocketTransport(daemon.path + ".none")
	response, err := auto.Send("prune", dryRun)
	if err != nil || response.Transport != "cli" {
		t.Fatalf("%+v, %v", response, err)
	}
	if calls := readCalls(t, logPath); len(calls) != 1 || strings.Join(calls[0].Argv, " ") != "prune --dry-run" {
		t.Fatalf("calls = %v", calls)
	}
}

// pruner answers prune with a report and keeps the payloads it was sent.
type pruner struct {
	report   map[string]any
	payloads []map[string]any
}

func (p *pruner) Send(_ string, payload map[string]any) (*astrolab.Response, error) {
	p.payloads = append(p.payloads, maps.Clone(payload))
	return &astrolab.Response{Result: p.report, Transport: "socket"}, nil
}

func pruneReport(rawDeleted, rawKept, parts, bytes, days string) map[string]any {
	return map[string]any{
		"raw_deleted": json.Number(rawDeleted), "raw_kept": json.Number(rawKept), "parts_deleted": json.Number(parts),
		"bytes_freed": json.Number(bytes), "days_expired": json.Number(days),
	}
}

func TestPruneSaysWhatItDidAndWhetherItWasADryRun(t *testing.T) {
	for name, tc := range map[string]struct {
		line      string
		report    map[string]any
		want      []string
		notWanted []string
	}{
		"deleted": {"astrolab:prune", pruneReport("2", "0", "1", "300", "1"),
			[]string{"Deleted 2 raw files and 1 part, freeing 300 bytes.", "Days expired: 1."},
			[]string{"Dry run", "Would", "kept"}},
		"nothing": {"astrolab:prune", pruneReport("0", "0", "0", "0", "0"),
			[]string{"Nothing was deleted."}, []string{"Dry run", "kept", "expired"}},
		"kept": {"astrolab:prune", pruneReport("0", "3", "0", "0", "0"),
			[]string{"Nothing was deleted.", "Raw files past retention that were kept: 3 (not fully compacted, changed, or busy)."},
			nil},
		"dry run": {"astrolab:prune --dry-run", pruneReport("2", "1", "1", "300", "1"),
			[]string{"Dry run: nothing was deleted.", "Would delete 2 raw files and 1 part, freeing 300 bytes.",
				"Days that would expire: 1.", "Raw files past retention that would be kept: 1 ("},
			[]string{"Deleted 2", "Days expired"}},
		"dry run of nothing": {"astrolab:prune --dry-run", pruneReport("0", "0", "0", "0", "0"),
			[]string{"Dry run: nothing was deleted.", "Nothing would be deleted."}, []string{"Would delete"}},
	} {
		transport := &pruner{report: tc.report}
		client := laraveltest.New(t, options(transport))

		result := client.Command(tc.line).AssertSuccessful()

		sent := map[string]any{
			"dry_run": strings.HasSuffix(tc.line, "--dry-run"), "retention_days_raw": int64(14), "retention_days_parquet": int64(400),
		}
		if !reflect.DeepEqual(transport.payloads, []map[string]any{sent}) {
			t.Errorf("%s: sent %v, want %v", name, transport.payloads, sent)
		}
		output := result.Stdout + result.Stderr
		for _, want := range tc.want {
			if !strings.Contains(output, want) {
				t.Errorf("%s: no %q in:\n%s", name, want, output)
			}
		}
		for _, unwanted := range append(tc.notWanted, "raw_deleted") {
			if strings.Contains(output, unwanted) {
				t.Errorf("%s: %q in:\n%s", name, unwanted, output)
			}
		}
	}
}

func TestOnlyPruneHasADryRun(t *testing.T) {
	transport := &pruner{}
	client := laraveltest.New(t, options(transport))

	client.Command("astrolab:compact --dry-run").AssertFailed()
	client.Command("astrolab:aggregate --dry-run").AssertFailed()

	if len(transport.payloads) != 0 {
		t.Fatalf("sent %v", transport.payloads)
	}
}

// Through the package as an application runs it: auto mode, with no daemon listening.
func TestAnInstalledDryRunStaysOneThroughTheFallback(t *testing.T) {
	base := t.TempDir()
	log := filepath.Join(base, "args")
	engineScript(t, base, `echo "$@" >> `+log+`; echo '{}'`)
	client := appIn(t, base, nil, nil)

	client.Command("astrolab:prune --dry-run").AssertSuccessful()

	if got := strings.TrimSpace(read(t, log)); got != "prune --dry-run --retention-days-raw 14 --retention-days-parquet 400" {
		t.Fatalf("the binary got %q", got)
	}
}

func TestCLIPassesTheExpectedRetentionToTheBinary(t *testing.T) {
	binary, logPath := fakeBinary(t)
	cli := astrolab.NewCLITransport(binary)
	for _, payload := range []map[string]any{
		{"dry_run": true, "retention_days_raw": int64(0), "retention_days_parquet": 9},
		{"dry_run": false, "retention_days_raw": uint(7), "retention_days_parquet": json.Number("8")},
	} {
		if _, err := cli.Send("prune", payload); err != nil {
			t.Fatalf("%v: %v", payload, err)
		}
	}
	var argv []string
	for _, c := range readCalls(t, logPath) {
		argv = append(argv, strings.Join(c.Argv, " "))
	}
	want := []string{
		"prune --dry-run --retention-days-raw 0 --retention-days-parquet 9",
		"prune --retention-days-raw 7 --retention-days-parquet 8",
	}
	if !reflect.DeepEqual(argv, want) {
		t.Fatalf("argv = %q, want %q", argv, want)
	}

	// Both or neither, and only whole numbers: the engine must not be left to guess one.
	for _, payload := range []map[string]any{
		{"retention_days_raw": 7}, {"retention_days_parquet": 8},
		{"retention_days_raw": "7", "retention_days_parquet": 8},
		{"retention_days_raw": -1, "retention_days_parquet": 8},
		{"retention_days_raw": 7.5, "retention_days_parquet": 8},
	} {
		if _, err := cli.Send("prune", payload); err == nil {
			t.Errorf("%v was run", payload)
		}
	}
	if calls := readCalls(t, logPath); len(calls) != 2 {
		t.Fatalf("the binary ran again: %v", calls)
	}
}

func TestTheExpectedRetentionIsTheOneWrittenToTheEngineConfiguration(t *testing.T) {
	for name, tc := range map[string]struct {
		storage      map[string]any
		raw, parquet int64
	}{
		"the engine's defaults": {nil, 14, 400},
		"settings":              {map[string]any{"retention_days_raw": 30, "retention_days_parquet": uint64(90)}, 30, 90},
		"one setting":           {map[string]any{"retention_days_parquet": int64(90)}, 14, 90},
	} {
		base := t.TempDir()
		engineScript(t, base, "exit 0")
		transport := &pruner{}
		client := appIn(t, base, transport, nil, func(s *astrolab.Settings) { s.Storage = tc.storage })
		client.Command("astrolab:install").AssertSuccessful()
		client.Command("astrolab:prune").AssertSuccessful()

		toml := read(t, filepath.Join(base, "storage", "astrolab", "astrolab.toml"))
		for _, line := range []string{
			fmt.Sprintf("retention_days_raw = %d\n", tc.raw), fmt.Sprintf("retention_days_parquet = %d\n", tc.parquet),
		} {
			if !strings.Contains(toml, line) {
				t.Errorf("%s: no %q in:\n%s", name, line, toml)
			}
		}
		want := map[string]any{"dry_run": false, "retention_days_raw": tc.raw, "retention_days_parquet": tc.parquet}
		if !reflect.DeepEqual(transport.payloads, []map[string]any{want}) {
			t.Errorf("%s: sent %v, want %v", name, transport.payloads, want)
		}
	}

	for _, bad := range []any{"30", -1, true} {
		opts := options(&wire{}, func(s *astrolab.Settings) { s.Storage = map[string]any{"retention_days_raw": bad} })
		opts.Config = laraveltest.Config()
		opts.Config.App.BasePath = t.TempDir()
		_, err := laravel.New(opts)
		var config *astrolab.ConfigError
		if !errors.As(err, &config) || config.Key != "storage.retention_days_raw" {
			t.Errorf("%v: %v", bad, err)
		}
	}
}

func TestPruneExplainsWhyTheEngineRefused(t *testing.T) {
	const (
		retention = "the engine's retention differs from the application's settings"
		unfit     = "the engine binary does not fit this package"
	)
	for name, tc := range map[string]struct {
		code, details string
		want          []string
		unwanted      string
	}{
		"another retention": {"invalid_request", `{"reason":"retention_mismatch"}`,
			[]string{retention, "astrolab:install --force", "restart the daemon"}, unfit},
		"an engine without the fields": {"invalid_request", `{"reason":"payload_shape"}`,
			[]string{unfit, "astrolab:doctor", "restart the daemon"}, retention},
		"no reason": {"invalid_request", `{}`,
			[]string{unfit, "astrolab:doctor", "restart the daemon"}, retention},
		"an engine without the flags": {"usage_error", `{"reason":"unknown_flag"}`,
			[]string{unfit, "astrolab:doctor", "restart the daemon"}, retention},
	} {
		body := `"ok":false,"error":{"code":"` + tc.code + `","message":"refused","details":` + tc.details + `}`
		base := t.TempDir()
		engineScript(t, base, `echo '{"protocol_version":1,`+body+`}' >&2; exit 1`)
		daemon := startDaemon(t, func(request map[string]any) []byte {
			id, _ := json.Marshal(request["id"])
			return astrolab.Frame([]byte(`{"id":` + string(id) + `,` + body + `}`))
		})

		for _, mode := range []string{astrolab.ModeCLI, astrolab.ModeSocket} {
			client := appIn(t, base, nil, nil, func(s *astrolab.Settings) { s.Mode, s.Socket = mode, daemon.path })
			for _, line := range []string{"astrolab:prune", "astrolab:prune --dry-run"} {
				result := client.Command(line).AssertFailed().AssertErrorOutputContains("Nothing was deleted")
				for _, want := range tc.want {
					result.AssertErrorOutputContains(want)
				}
				result.AssertErrorOutputMissing(tc.unwanted)
				if !errors.Is(result.Err, &astrolab.EngineError{Code: tc.code}) {
					t.Errorf("%s %s %s: %v", name, mode, line, result.Err)
				}
			}
		}
	}
}
