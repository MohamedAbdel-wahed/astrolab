package astrolab_test

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"go/parser"
	"go/token"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/console"
	"go.laravel.com/laraveltest"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// engineScript writes an executable at storage/astrolab/bin/astrolab under base.
func engineScript(t *testing.T, base, script string) string {
	t.Helper()
	path := filepath.Join(base, "storage", "astrolab", "bin", "astrolab")
	if err := os.MkdirAll(filepath.Dir(path), 0o750); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("#!/bin/sh\n"+script+"\n"), 0o750); err != nil {
		t.Fatal(err)
	}
	return path
}

func sum(t *testing.T, path string) string {
	t.Helper()
	body, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	digest := sha256.Sum256(body)
	return hex.EncodeToString(digest[:])
}

// appIn builds the application with base as its root directory.
func appIn(t *testing.T, base string, transport astrolab.Transport, env map[string]string, configure ...func(*astrolab.Settings)) *laraveltest.Client {
	t.Helper()
	vars := map[string]string{"APP_BASE_PATH": base}
	for k, v := range env {
		vars[k] = v
	}
	return laraveltest.New(t, options(transport, configure...), laraveltest.Env(vars))
}

func read(t *testing.T, path string) string {
	t.Helper()
	body, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return string(body)
}

func mode(t *testing.T, path string) os.FileMode {
	t.Helper()
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	return info.Mode().Perm()
}

func TestInstallKeepsStorageOutOfGit(t *testing.T) {
	base := t.TempDir()
	binary := engineScript(t, base, "exit 0")
	client := appIn(t, base, &wire{}, map[string]string{"ASTROLAB_BINARY_SHA256": sum(t, binary)})
	ignore := filepath.Join(base, "storage", "astrolab", ".gitignore")

	client.Command("astrolab:install").AssertSuccessful()
	if got := read(t, ignore); got != "*\n!.gitignore\n" {
		t.Errorf(".gitignore: %q", got)
	}
	if err := os.WriteFile(ignore, []byte("mine\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	client.Command("astrolab:install").AssertSuccessful()
	if got := read(t, ignore); got != "mine\n" {
		t.Errorf(".gitignore was overwritten: %q", got)
	}
}

func TestInstallWritesNoGitignoreForDataElsewhere(t *testing.T) {
	base := t.TempDir()
	binary := engineScript(t, t.TempDir(), "exit 0")
	home := filepath.Join(base, "storage", "astrolab")
	if err := os.MkdirAll(home, 0o750); err != nil {
		t.Fatal(err)
	}
	elsewhere := filepath.Join(t.TempDir(), "data")
	client := appIn(t, base, &wire{}, map[string]string{
		"ASTROLAB_STORAGE": elsewhere, "ASTROLAB_BINARY": binary, "ASTROLAB_BINARY_SHA256": sum(t, binary),
	})

	client.Command("astrolab:install").AssertSuccessful()
	if _, err := os.Stat(filepath.Join(home, ".gitignore")); !os.IsNotExist(err) {
		t.Errorf(".gitignore: %v", err)
	}
}

func TestInstallWritesTheEngineConfigurationAndStorage(t *testing.T) {
	base := t.TempDir()
	binary := engineScript(t, base, "exit 0")
	client := appIn(t, base, &wire{}, map[string]string{"ASTROLAB_BINARY_SHA256": sum(t, binary)})

	client.Command("astrolab:install").AssertSuccessful().AssertErrorOutputContains("SHA-256 verified")

	root := filepath.Join(base, "storage", "astrolab")
	file := filepath.Join(root, "astrolab.toml")
	body := read(t, file)
	for _, want := range []string{
		`binary = "` + binary + `"`,
		`mode = "auto"`,
		`export_dir = "` + filepath.Join(root, "exports") + `"`,
		"[sources.events.money.amount]",
		`base_dir = "` + filepath.Join(base, "storage", "logs") + `"`,
	} {
		if !strings.Contains(body, want) {
			t.Errorf("astrolab.toml lacks %s:\n%s", want, body)
		}
	}
	if got := mode(t, file); got != 0o640 {
		t.Errorf("astrolab.toml mode %o", got)
	}
	for _, dir := range []string{root, filepath.Join(root, "exports")} {
		if got := mode(t, dir); got != 0o750 {
			t.Errorf("%s mode %o", dir, got)
		}
	}
}

// A binary kept outside the storage root is in a directory other programs use, such as
// /usr/local/bin: installing must not change it.
func TestInstallLeavesTheDirectoryOfAnOutsideBinaryAlone(t *testing.T) {
	base, shared := t.TempDir(), t.TempDir()
	if err := os.Chmod(shared, 0o755); err != nil {
		t.Fatal(err)
	}
	binary := filepath.Join(shared, "astrolab")
	if err := os.WriteFile(binary, []byte("#!/bin/sh\n"), 0o755); err != nil {
		t.Fatal(err)
	}

	appIn(t, base, &wire{}, map[string]string{"ASTROLAB_BINARY": binary}).
		Command("astrolab:install").AssertSuccessful()

	if got := mode(t, shared); got != 0o755 {
		t.Fatalf("the binary's directory is now %04o", got)
	}
}

func TestInstallKeepsAnExistingEngineConfigurationUnlessForced(t *testing.T) {
	base := t.TempDir()
	engineScript(t, base, "exit 0")
	file := filepath.Join(base, "storage", "astrolab", "astrolab.toml")
	if err := os.WriteFile(file, []byte("# tuned by hand\n"), 0o640); err != nil {
		t.Fatal(err)
	}
	client := appIn(t, base, &wire{}, nil)

	client.Command("astrolab:install").AssertSuccessful().AssertErrorOutputContains("was kept")
	if got := read(t, file); got != "# tuned by hand\n" {
		t.Fatalf("overwritten: %q", got)
	}
	client.Command("astrolab:install --force").AssertSuccessful()
	if got := read(t, file); !strings.Contains(got, "[engine]") {
		t.Fatalf("not rewritten: %q", got)
	}
}

func TestInstallFails(t *testing.T) {
	cases := []struct {
		name, want string
		env        map[string]string
		configure  func(*astrolab.Settings)
		engine     bool
	}{
		{name: "no binary", want: "not found or not executable", engine: false},
		{name: "wrong checksum", want: "does not match", engine: true,
			env: map[string]string{"ASTROLAB_BINARY_SHA256": strings.Repeat("0", 64)}},
		{name: "storage under public", want: "public directory", engine: true,
			configure: func(s *astrolab.Settings) { s.Root = "public/astrolab" }},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			base := t.TempDir()
			if err := os.MkdirAll(filepath.Join(base, "public"), 0o755); err != nil {
				t.Fatal(err)
			}
			if tc.engine {
				engineScript(t, base, "exit 0")
			}
			var configure []func(*astrolab.Settings)
			if tc.configure != nil {
				configure = append(configure, tc.configure)
			}
			appIn(t, base, &wire{}, tc.env, configure...).Command("astrolab:install").
				AssertFailed().AssertErrorOutputContains(tc.want)
		})
	}
}

func TestMakeReportWritesAReportType(t *testing.T) {
	base := t.TempDir()
	client := appIn(t, base, &wire{}, nil)

	client.Command("astrolab:make-report HTTPErrors").AssertSuccessful().AssertErrorOutputContains("reports.HTTPErrors{}")

	file := filepath.Join(base, "reports", "http_errors_report.go")
	body := read(t, file)
	if _, err := parser.ParseFile(token.NewFileSet(), file, body, 0); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"package reports", "type HTTPErrors struct{}", `return "http-errors"`} {
		if !strings.Contains(body, want) {
			t.Errorf("lacks %s:\n%s", want, body)
		}
	}

	client.Command("astrolab:make-report HTTPErrors").AssertFailed().AssertErrorOutputContains("already exists")
	client.Command("astrolab:make-report --force HTTPErrors").AssertSuccessful()
}

func TestMakeReportRefusesAPath(t *testing.T) {
	base := t.TempDir()
	client := appIn(t, base, &wire{}, nil)

	client.Command("astrolab:make-report ../Escape").AssertFailed().AssertErrorOutputContains("StudlyCase")

	if _, err := os.Stat(filepath.Join(base, "reports")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("something was written: %v", err)
	}
}

func installed(t *testing.T, transport *wire, env map[string]string) (string, *laraveltest.Client) {
	t.Helper()
	base := t.TempDir()
	engineScript(t, base, `echo "engine checks passed"`)
	if err := os.MkdirAll(filepath.Join(base, "storage", "logs"), 0o750); err != nil {
		t.Fatal(err)
	}
	client := appIn(t, base, transport, env)
	client.Command("astrolab:install").AssertSuccessful()
	return base, client
}

func TestDoctorPassesAfterInstall(t *testing.T) {
	transport := &wire{result: map[string]any{"version": "0.1.0"}}
	_, client := installed(t, transport, nil)

	client.Command("astrolab:doctor").AssertSuccessful().
		AssertOutputContains("engine checks passed").
		AssertErrorOutputContains("matches the settings").
		AssertErrorOutputContains("daily-orders").
		AssertErrorOutputContains("no failures")
}

func TestDoctorFails(t *testing.T) {
	cases := []struct {
		name, want string
		break_     func(t *testing.T, base string, transport *wire)
	}{
		{"version differs from the pin", "pins 0.1.0", func(_ *testing.T, _ string, w *wire) {
			w.result = map[string]any{"version": "9.9.9"}
		}},
		{"engine unreachable", "engine_unavailable", func(_ *testing.T, _ string, w *wire) {
			w.err = &astrolab.UnavailableError{Message: "no transport at /srv/secret."}
		}},
		{"storage widened", "expected 0750", func(t *testing.T, base string, _ *wire) {
			if err := os.Chmod(filepath.Join(base, "storage", "astrolab"), 0o777); err != nil {
				t.Fatal(err)
			}
		}},
		{"source directory gone", "source app_log", func(t *testing.T, base string, _ *wire) {
			if err := os.RemoveAll(filepath.Join(base, "storage", "logs")); err != nil {
				t.Fatal(err)
			}
		}},
		{"engine doctor fails", "engine doctor", func(t *testing.T, base string, _ *wire) {
			engineScript(t, base, "exit 1")
		}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			transport := &wire{result: map[string]any{"version": "0.1.0"}}
			base, client := installed(t, transport, nil)
			tc.break_(t, base, transport)

			result := client.Command("astrolab:doctor").AssertFailed().AssertErrorOutputContains(tc.want)

			if strings.Contains(result.Stderr, "/srv/secret") {
				t.Errorf("doctor quoted a transport's message: %s", result.Stderr)
			}
		})
	}
}

func TestDoctorWarnsWhenTheEngineConfigurationDrifts(t *testing.T) {
	base, client := installed(t, &wire{result: map[string]any{"version": "0.1.0"}}, nil)
	file := filepath.Join(base, "storage", "astrolab", "astrolab.toml")
	if err := os.WriteFile(file, []byte("# edited\n"), 0o640); err != nil {
		t.Fatal(err)
	}

	client.Command("astrolab:doctor").AssertSuccessful().AssertErrorOutputContains("no longer matches")
}

type syncBuffer struct {
	mu      sync.Mutex
	buffer  bytes.Buffer
	written chan struct{}
}

func (b *syncBuffer) Write(p []byte) (int, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	n, err := b.buffer.Write(p)
	select {
	case b.written <- struct{}{}:
	default:
	}
	return n, err
}

func (b *syncBuffer) String() string {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.buffer.String()
}

func TestTheDaemonRunsUntilItsContextEndsAndIsAskedToStop(t *testing.T) {
	base := t.TempDir()
	engineScript(t, base, `trap 'echo "got TERM"; exit 0' TERM
echo "args: $*"
while :; do sleep 0.02; done`)
	config := filepath.Join(base, "storage", "astrolab", "astrolab.toml")
	if err := os.WriteFile(config, nil, 0o640); err != nil {
		t.Fatal(err)
	}
	opts := options(&wire{})
	opts.Config = laraveltest.Config()
	opts.Config.App.BasePath = base
	app, err := laravel.New(opts)
	if err != nil {
		t.Fatal(err)
	}
	defer app.Close()

	out := &syncBuffer{written: make(chan struct{}, 1)}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	done := make(chan error, 1)
	go func() { done <- app.Call(ctx, console.New(nil, out, io.Discard), "astrolab:daemon") }()

	select {
	case <-out.written:
	case err := <-done:
		t.Fatalf("the daemon did not start: %v", err)
	}
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("a requested stop is not a failure: %v", err)
	}
	want := "args: daemon --config " + config
	if got := out.String(); !strings.Contains(got, want) || !strings.Contains(got, "got TERM") {
		t.Fatalf("output %q", got)
	}
}

func TestTheDaemonFailsWithoutABinaryOrWhenItExitsWithAFailure(t *testing.T) {
	base := t.TempDir()
	client := appIn(t, base, &wire{}, nil)
	client.Command("astrolab:daemon").AssertFailed().AssertErrorOutputContains("missing or not executable")

	engineScript(t, base, "exit 3")
	client.Command("astrolab:daemon").AssertFailed().AssertErrorOutputContains("failure status")
}
