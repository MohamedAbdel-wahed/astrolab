package astrolab_test

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"io"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/console"
	"go.laravel.com/laraveltest"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

var maintenanceOps = []string{"compact", "aggregate", "prune"}

type contextSender interface {
	SendContext(ctx context.Context, op string, payload map[string]any) (*astrolab.Response, error)
}

// slowDaemon answers every request after delay.
func slowDaemon(t *testing.T, delay time.Duration) *fakeDaemon {
	t.Helper()
	return startDaemon(t, func(request map[string]any) []byte {
		time.Sleep(delay)
		return okFrame(t, request, map[string]any{"accepted": 0})
	})
}

func TestMaintenanceHasItsOwnTimeoutOnBothTransports(t *testing.T) {
	daemon := slowDaemon(t, 300*time.Millisecond)
	socket := astrolab.NewSocketTransport(daemon.path)
	binary, _ := fakeBinary(t)
	t.Setenv("ASTROLAB_FAKE_ENGINE_DELAY", "300ms")
	cli := astrolab.NewCLITransport(binary)

	socket.ReadTimeout, socket.MaintenanceTimeout = 50*time.Millisecond, time.Minute
	cli.Timeout, cli.MaintenanceTimeout = 50*time.Millisecond, time.Minute

	for name, transport := range map[string]astrolab.Transport{"socket": socket, "cli": cli} {
		for _, op := range maintenanceOps {
			if _, err := transport.Send(op, nil); err != nil {
				t.Errorf("%s %s: %v", name, op, err)
			}
		}
		// Queries and ingest keep the short timeout.
		for op, payload := range map[string]map[string]any{"query": {}, "ingest": {"events": []map[string]any{}}} {
			var unavailable *astrolab.UnavailableError
			if _, err := transport.Send(op, payload); !errors.As(err, &unavailable) {
				t.Errorf("%s %s: %v, want a timeout", name, op, err)
			}
		}
	}
}

func TestMaintenanceTimeoutDefaultsToAnHour(t *testing.T) {
	if got := astrolab.NewSocketTransport("s").MaintenanceTimeout; got != time.Hour {
		t.Errorf("socket: %v", got)
	}
	if got := astrolab.NewCLITransport("b").MaintenanceTimeout; got != time.Hour {
		t.Errorf("cli: %v", got)
	}
}

func TestMaintenanceTimeoutIsASettingThatStaysOutOfTheEngineConfiguration(t *testing.T) {
	for name, tc := range map[string]struct {
		env  map[string]string
		want time.Duration
	}{
		"default":     {nil, time.Hour},
		"environment": {map[string]string{"ASTROLAB_MAINTENANCE_TIMEOUT": "90m"}, 90 * time.Minute},
	} {
		var got time.Duration
		base := t.TempDir()
		engineScript(t, base, "exit 0")
		client := appIn(t, base, &wire{}, tc.env, func(s *astrolab.Settings) { got = s.MaintenanceTimeout })
		client.Command("astrolab:install").AssertSuccessful()

		if got != tc.want {
			t.Errorf("%s: %v, want %v", name, got, tc.want)
		}
		if body := read(t, filepath.Join(base, "storage", "astrolab", "astrolab.toml")); strings.Contains(body, "maintenance") {
			t.Errorf("%s: the engine refuses unknown keys:\n%s", name, body)
		}
	}

	// The setting reaches the transports the package builds.
	base := t.TempDir()
	engineScript(t, base, "exec sleep 5")
	client := appIn(t, base, nil, map[string]string{"ASTROLAB_MODE": "cli", "ASTROLAB_MAINTENANCE_TIMEOUT": "100ms"})
	result := client.Command("astrolab:compact").AssertFailed()
	var unavailable *astrolab.UnavailableError
	if !errors.As(result.Err, &unavailable) {
		t.Fatalf("got %v", result.Err)
	}

	for _, bad := range []string{"soon", "0s", "-1h"} {
		_, err := laravelNew(t, map[string]string{"ASTROLAB_MAINTENANCE_TIMEOUT": bad})
		var config *astrolab.ConfigError
		if !errors.As(err, &config) || config.Key != "ASTROLAB_MAINTENANCE_TIMEOUT" {
			t.Errorf("%q: %v", bad, err)
		}
	}
}

func laravelNew(t *testing.T, env map[string]string) (*laravel.App, error) {
	t.Helper()
	for key, value := range env {
		t.Setenv(key, value)
	}
	opts := options(&wire{})
	opts.Config = laraveltest.Config()
	opts.Config.App.BasePath = t.TempDir()
	app, err := laravel.New(opts)
	if err == nil {
		t.Cleanup(func() { app.Close() })
	}
	return app, err
}

// The daemon may still be doing the work: running it again on the CLI is never right.
func TestAutoNeverRunsADeliveredMaintenanceOpAgain(t *testing.T) {
	daemon := startDaemon(t, func(map[string]any) []byte { return nil }) // close without answering
	for _, op := range maintenanceOps {
		cli := &wire{}
		auto := &astrolab.AutoTransport{Socket: astrolab.NewSocketTransport(daemon.path), CLI: cli}

		_, err := auto.Send(op, nil)

		var unavailable *astrolab.UnavailableError
		if !errors.As(err, &unavailable) || !unavailable.RequestMayHaveBeenDelivered {
			t.Errorf("%s: %v", op, err)
		}
		if ran := cli.sentOps(); len(ran) != 0 {
			t.Errorf("%s: the CLI ran %v", op, ran)
		}
	}
}

func TestACancelledContextStopsWaiting(t *testing.T) {
	daemon := slowDaemon(t, 5*time.Second)
	binary, _ := fakeBinary(t)
	t.Setenv("ASTROLAB_FAKE_ENGINE_DELAY", "5s")

	fallback := &wire{}
	for name, transport := range map[string]contextSender{
		"socket": astrolab.NewSocketTransport(daemon.path),
		"cli":    astrolab.NewCLITransport(binary),
		"auto":   &astrolab.AutoTransport{Socket: astrolab.NewSocketTransport(daemon.path), CLI: fallback},
	} {
		ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
		defer cancel()
		started := time.Now()

		_, err := transport.SendContext(ctx, "compact", nil)

		if waited := time.Since(started); waited > 2*time.Second {
			t.Errorf("%s waited %v", name, waited)
		}
		var unavailable *astrolab.UnavailableError
		if !errors.Is(err, context.DeadlineExceeded) || !errors.As(err, &unavailable) || !unavailable.RequestMayHaveBeenDelivered {
			t.Errorf("%s: %v", name, err)
		}
	}
	if ran := fallback.sentOps(); len(ran) != 0 {
		t.Errorf("the CLI ran %v", ran)
	}
}

func TestAStoppedMaintenanceCommandStopsWaiting(t *testing.T) {
	daemon := slowDaemon(t, 5*time.Second)
	opts := options(nil, func(s *astrolab.Settings) { s.Mode, s.Socket = astrolab.ModeSocket, daemon.path })
	opts.Config = laraveltest.Config()
	opts.Config.App.BasePath = t.TempDir()
	app, err := laravel.New(opts)
	if err != nil {
		t.Fatal(err)
	}
	defer app.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
	defer cancel()
	started := time.Now()

	err = app.Call(ctx, console.New(nil, io.Discard, io.Discard), "astrolab:compact")

	if waited := time.Since(started); !errors.Is(err, context.DeadlineExceeded) || waited > 2*time.Second {
		t.Fatalf("after %v: %v", waited, err)
	}
}

func compactReport(counts map[string]string) map[string]any {
	report := map[string]any{}
	for _, key := range []string{"raw_files", "parts_written", "rows", "skipped_lines", "bytes_read", "orphans_removed", "restarted_files"} {
		report[key] = json.Number(cmp.Or(counts[key], "0"))
	}
	return report
}

func TestCompactSaysWhatItDid(t *testing.T) {
	for name, tc := range map[string]struct {
		counts    map[string]string
		want      []string
		notWanted []string
	}{
		"nothing": {nil, []string{"Nothing to compact."}, []string{"Compacted", "leftover", "Skipped"}},
		"work": {
			map[string]string{"raw_files": "2", "parts_written": "3", "rows": "40", "bytes_read": "5000"},
			[]string{"Compacted 40 rows from 2 raw files into 3 parts (5000 bytes read)."},
			[]string{"Nothing", "leftover", "Skipped", "rewritten"},
		},
		"trouble": {
			map[string]string{"raw_files": "1", "parts_written": "1", "rows": "1", "skipped_lines": "4", "restarted_files": "5"},
			[]string{"Skipped 4 lines that held no event.", "Read 5 rewritten raw files again from the start."},
			[]string{"leftover"},
		},
		"only leftovers": {
			map[string]string{"orphans_removed": "6"},
			[]string{"Nothing to compact.", "Removed 6 leftover files of an interrupted run."},
			[]string{"Compacted"},
		},
	} {
		client := laraveltest.New(t, options(&wire{result: compactReport(tc.counts)}))

		result := client.Command("astrolab:compact").AssertSuccessful()

		output := result.Stdout + result.Stderr
		for _, want := range tc.want {
			if !strings.Contains(output, want) {
				t.Errorf("%s: no %q in:\n%s", name, want, output)
			}
		}
		for _, unwanted := range append(tc.notWanted, "raw_files") {
			if strings.Contains(output, unwanted) {
				t.Errorf("%s: %q in:\n%s", name, unwanted, output)
			}
		}
	}
}

func TestCompactExplainsThatAnotherOneIsRunning(t *testing.T) {
	locked := &astrolab.EngineError{Code: astrolab.CodeCompactionLocked, Message: "another compaction is running"}
	client := laraveltest.New(t, options(&wire{err: locked}))

	result := client.Command("astrolab:compact").AssertFailed().
		AssertErrorOutputContains("Another compaction or prune is running, so this one did nothing")

	var engine *astrolab.EngineError
	if !errors.As(result.Err, &engine) || engine != locked {
		t.Fatalf("got %v", result.Err)
	}
}

// reentrant runs again from inside the first compaction, as the next due run would.
type reentrant struct {
	wire
	again func()
}

func (r *reentrant) Send(op string, payload map[string]any) (*astrolab.Response, error) {
	response, err := r.wire.Send(op, payload)
	// Only the compaction's goroutine may touch again: tasks due together run at once.
	if op == "compact" && r.again != nil {
		again := r.again
		r.again = nil
		again()
	}
	return response, err
}

func TestAScheduledCompactionDoesNotOverlapItself(t *testing.T) {
	transport := &reentrant{wire: wire{result: compactReport(nil)}}
	client := laraveltest.New(t, options(transport), laraveltest.Env(map[string]string{"ASTROLAB_SCHEDULE": "true"}))
	client.TravelTo(time.Date(2030, time.March, 4, 3, 0, 0, 0, time.UTC))
	ran := false
	transport.again = func() {
		ran = true
		client.Command("schedule:run")
	}

	client.Command("schedule:run")

	compactions := len(slices.DeleteFunc(transport.sentOps(), func(op string) bool { return op != "compact" }))
	if !ran || compactions != 1 {
		t.Fatalf("overlapped: %v, ran again: %v, ops %v", compactions, ran, transport.sentOps())
	}
}
