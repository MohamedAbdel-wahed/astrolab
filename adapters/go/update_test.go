package astrolab_test

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"

	"go.laravel.com/laraveltest"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

const module = "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"

const goMod = "module app\n\ngo 1.27\n\ntoolchain go1.27.5\n\nrequire " + module + " v0.1.0\n"

// engineOf is a stand-in engine that says it is the given version.
func engineOf(version string) string {
	return `case "$1" in version) echo '{"version":"` + version + `"}';; *) echo ok;; esac`
}

// updating is an application with an older engine, and a machine whose go command and release
// folder are stand-ins.
type updating struct {
	t                   *testing.T
	base, binary        string
	release             string
	oldSum, newSum      string
	env                 map[string]string
	configure           []func(*astrolab.Settings)
	latest, listed      string // what `go list -u` offers; listed overrides the whole answer
	get, build          func() error
	calls               []string
	terminal, hasGo     bool
	arch, childFinished string
}

func newUpdating(t *testing.T) *updating {
	t.Helper()
	base := t.TempDir()
	u := &updating{t: t, base: base, release: t.TempDir(), latest: "v0.2.0", hasGo: true, arch: "x86_64"}
	u.binary = engineScript(t, base, engineOf("0.0.9"))
	u.oldSum = sum(t, u.binary)

	name := "astrolab-0.1.0-linux-x86_64"
	body := []byte("#!/bin/sh\n" + engineOf("0.1.0") + "\n")
	digest := sha256.Sum256(body)
	u.newSum = hex.EncodeToString(digest[:])
	u.write(filepath.Join(u.release, name), string(body))
	u.write(filepath.Join(u.release, "SHA256SUMS"), strings.Repeat("0", 64)+"  other\n"+u.newSum+"  "+name+"\n")

	u.write(filepath.Join(base, "go.mod"), goMod)
	u.write(filepath.Join(base, "go.sum"), "sums before\n")
	u.write(filepath.Join(base, ".env"), "APP_NAME=shop\nASTROLAB_BINARY_SHA256="+u.oldSum+"\nOTHER=1\n")
	if err := os.MkdirAll(filepath.Join(base, "storage", "logs"), 0o750); err != nil {
		t.Fatal(err)
	}
	u.env = map[string]string{"ASTROLAB_BINARY_SHA256": u.oldSum, "ASTROLAB_MODE": "cli", "APP_URL": "https://shop.example"}
	t.Cleanup(astrolab.UseUpdateHost(astrolab.UpdateHost{}))
	return u
}

func (u *updating) write(path, body string) {
	u.t.Helper()
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		u.t.Fatal(err)
	}
}

func (u *updating) app() *laraveltest.Client {
	return appIn(u.t, u.base, nil, u.env, u.configure...)
}

var required = regexp.MustCompile(regexp.QuoteMeta(module) + ` (v\S+)`)

// host is the machine as the test has set it. The built application runs in this process.
func (u *updating) host() astrolab.UpdateHost {
	return astrolab.UpdateHost{
		HasGo: u.hasGo, Terminal: u.terminal, Arch: u.arch,
		Fetch: func(_ context.Context, url string) (io.ReadCloser, error) {
			rest, ok := strings.CutPrefix(url, "https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/download/v0.1.0/")
			if !ok {
				return nil, errors.New("not the release: " + url)
			}
			return os.Open(filepath.Join(u.release, rest))
		},
		Run: func(_ context.Context, dir string, argv []string, stdout, stderr io.Writer) error {
			line := strings.Join(argv, " ")
			u.calls = append(u.calls, line)
			if dir != u.base {
				u.t.Errorf("%s ran in %s", line, dir)
			}
			switch {
			case strings.HasPrefix(line, "go list"):
				if u.listed != "" {
					_, err := io.WriteString(stdout, u.listed)
					return err
				}
				version := required.FindStringSubmatch(read(u.t, filepath.Join(u.base, "go.mod")))[1]
				update := ""
				if argv[3] == "-u" && version < u.latest {
					update = `,"Update":{"Version":"` + u.latest + `"}`
				}
				fmt.Fprintf(stdout, `{"Path":%q,"Version":%q%s}`, module, version, update)
				return nil
			case strings.HasPrefix(line, "go get "):
				// As go does when the module asks for a newer Go.
				u.write(filepath.Join(u.base, "go.mod"), "module app\n\ngo 1.28\n\ntoolchain go1.28.0\n\nrequire "+module+" "+strings.Split(argv[2], "@")[1]+"\n")
				u.write(filepath.Join(u.base, "go.sum"), "sums after\n")
				if u.get != nil {
					fmt.Fprintln(stderr, "go: module refused")
					return u.get()
				}
				return nil
			case strings.HasPrefix(line, "go build "):
				if u.build != nil {
					fmt.Fprintln(stderr, "app: undefined: astrolab.Gone")
					return u.build()
				}
				return nil
			}
			restore := astrolab.UseUpdateHost(u.host())
			defer restore()
			result := u.app().CommandArgs(argv[1:])
			u.childFinished = result.Stdout + result.Stderr
			io.WriteString(stdout, result.Stdout)
			io.WriteString(stderr, result.Stderr)
			return result.Err
		},
	}
}

func (u *updating) run(line string, options ...laraveltest.CommandOption) (int, string) {
	u.t.Helper()
	u.calls = nil
	astrolab.UseUpdateHost(u.host())
	result := u.app().Command(line, options...)
	return result.Code, result.Stdout + result.Stderr
}

// untouched fails if anything of the application changed.
func (u *updating) untouched() {
	u.t.Helper()
	if got := read(u.t, filepath.Join(u.base, "go.mod")); got != goMod {
		u.t.Errorf("go.mod:\n%s", got)
	}
	if got := read(u.t, filepath.Join(u.base, "go.sum")); got != "sums before\n" {
		u.t.Errorf("go.sum: %q", got)
	}
	u.engineKept()
}

func (u *updating) engineKept() {
	u.t.Helper()
	if sum(u.t, u.binary) != u.oldSum {
		u.t.Error("the engine was replaced")
	}
	if !strings.Contains(read(u.t, filepath.Join(u.base, ".env")), u.oldSum) {
		u.t.Error(".env was changed")
	}
	if _, err := os.Stat(filepath.Join(filepath.Dir(u.binary), ".download")); !os.IsNotExist(err) {
		u.t.Error("a download was left behind")
	}
}

func shows(t *testing.T, output string, wants ...string) {
	t.Helper()
	for _, want := range wants {
		if !strings.Contains(output, want) {
			t.Errorf("no %q in:\n%s", want, output)
		}
	}
}

func TestUpdateBringsEverythingUpToDate(t *testing.T) {
	u := newUpdating(t)
	code, output := u.run("astrolab:update --yes")
	if code != 0 {
		t.Fatalf("exit %d:\n%s", code, output)
	}
	shows(t, output,
		"Installed: v0.1.0    Newest: v0.2.0", "Astrolab is at v0.2.0.", "module v0.1.0 → v0.2.0",
		"engine 0.0.9 → 0.1.0, SHA-256 checked", "Build the application again", "Dashboard: https://shop.example/astrolab", "doctor: no failures.")

	want := []string{
		"go list -m -u -json " + module, "go get " + module + "@v0.2.0", "go build -o ", "astrolab:update --after=v0.1.0", "go list -m -json " + module,
	}
	if len(u.calls) != len(want) {
		t.Fatalf("calls %q", u.calls)
	}
	for i, call := range u.calls {
		if !strings.Contains(call, want[i]) {
			t.Errorf("call %d is %q, want %q", i, call, want[i])
		}
	}
	// The application's toolchain line is its own.
	if got := read(t, filepath.Join(u.base, "go.mod")); got != "module app\n\ngo 1.28\n\ntoolchain go1.27.5\n\nrequire "+module+" v0.2.0\n" {
		t.Errorf("go.mod:\n%s", got)
	}
	if sum(t, u.binary) != u.newSum || mode(t, u.binary) != 0o755 {
		t.Error("the engine was not replaced")
	}
	if got := read(t, filepath.Join(u.base, ".env")); got != "APP_NAME=shop\nASTROLAB_BINARY_SHA256="+u.newSum+"\nOTHER=1\n" {
		t.Errorf(".env:\n%s", got)
	}
	shows(t, read(t, filepath.Join(u.base, "storage", "astrolab", "astrolab.toml")), u.newSum, `version = "0.1.0"`)

	// Run again: nothing is left to do.
	u.env["ASTROLAB_BINARY_SHA256"] = u.newSum
	code, output = u.run("astrolab:update")
	if code != 0 || len(u.calls) != 1 {
		t.Errorf("exit %d, calls %q:\n%s", code, u.calls, output)
	}
	shows(t, output, "Astrolab is up to date", "doctor: no failures.")
}

func TestUpdateFinishesWhatAnInterruptedRunLeft(t *testing.T) {
	u := newUpdating(t)
	u.latest = "v0.1.0" // the module is current; the engine is not
	// Stopped between writing .env and placing the binary.
	u.env["ASTROLAB_BINARY_SHA256"] = u.newSum
	u.write(filepath.Join(u.base, ".env"), "ASTROLAB_BINARY_SHA256="+u.newSum+"\n")
	leftover := filepath.Join(filepath.Dir(u.binary), ".download")
	if err := os.Mkdir(leftover, 0o750); err != nil {
		t.Fatal(err)
	}
	u.write(filepath.Join(leftover, "astrolab-0.1.0-linux-x86_64"), "half")

	code, output := u.run("astrolab:update --yes")
	if code != 0 || sum(t, u.binary) != u.newSum {
		t.Fatalf("exit %d:\n%s", code, output)
	}
	shows(t, output, "download engine 0.1.0 (now: 0.0.9)", "The module is up to date; the rest is not.")
	if slices.ContainsFunc(u.calls, func(c string) bool { return strings.HasPrefix(c, "go get") }) || strings.Contains(output, "Set this") {
		t.Errorf("calls %q:\n%s", u.calls, output)
	}
}

func TestUpdateKeepsTheOldEngineOnABadDownload(t *testing.T) {
	for name, spoil := range map[string]func(u *updating){
		"checksum": func(u *updating) {
			u.write(filepath.Join(u.release, "astrolab-0.1.0-linux-x86_64"), "tampered")
		},
		"not listed": func(u *updating) { u.write(filepath.Join(u.release, "SHA256SUMS"), "") },
		"no release": func(u *updating) { u.release = u.base + "/nowhere" },
		"no engine":  func(u *updating) { u.arch = "" },
	} {
		t.Run(name, func(t *testing.T) {
			u := newUpdating(t)
			spoil(u)
			code, output := u.run("astrolab:update --yes")
			if code == 0 {
				t.Fatalf("succeeded:\n%s", output)
			}
			u.engineKept()
			shows(t, output, "The engine was not updated", "not everything went well")
		})
	}
}

func TestUpdatePutsTheModuleBack(t *testing.T) {
	refuse := func() error { return errors.New("exit status 1") }
	for name, c := range map[string]struct {
		spoil func(u *updating)
		want  string
	}{
		"go get": {func(u *updating) { u.get = refuse }, "go: module refused"},
		"build":  {func(u *updating) { u.build = refuse }, "undefined: astrolab.Gone"},
	} {
		t.Run(name, func(t *testing.T) {
			u := newUpdating(t)
			c.spoil(u)
			code, output := u.run("astrolab:update --yes")
			if code == 0 {
				t.Fatalf("succeeded:\n%s", output)
			}
			u.untouched()
			shows(t, output, c.want)
			if u.childFinished != "" {
				t.Error("the new build ran")
			}
		})
	}
}

func TestUpdateAsksBeforeItChangesAnything(t *testing.T) {
	for name, c := range map[string]struct {
		line     string
		terminal bool
		answer   string
		code     int
		want     string
	}{
		"dry run":     {"astrolab:update --dry-run", false, "", 0, "Dry run: nothing was changed."},
		"dry and yes": {"astrolab:update --dry-run --yes", true, "", 0, "Dry run: nothing was changed."},
		"no terminal": {"astrolab:update", false, "", 1, "Run it again with --yes. Nothing was changed."},
		"said no":     {"astrolab:update", true, "no", 1, "Nothing was changed."},
	} {
		t.Run(name, func(t *testing.T) {
			u := newUpdating(t)
			u.terminal = c.terminal
			var options []laraveltest.CommandOption
			if c.answer != "" {
				options = append(options, laraveltest.Answer("Update now?", c.answer))
			}
			code, output := u.run(c.line, options...)
			if code != c.code || len(u.calls) != 1 {
				t.Errorf("exit %d, calls %q", code, u.calls)
			}
			shows(t, output, c.want, "go get "+module+"@v0.2.0")
			u.untouched()
		})
	}

	u := newUpdating(t)
	u.terminal = true
	if code, output := u.run("astrolab:update", laraveltest.Answer("Update now?", "yes")); code != 0 || sum(t, u.binary) != u.newSum {
		t.Errorf("exit %d:\n%s", code, output)
	}
}

func TestUpdateChangesNothingWhereItCannotWork(t *testing.T) {
	for name, c := range map[string]struct {
		spoil func(u *updating)
		want  string
	}{
		"no go":       {func(u *updating) { u.hasGo = false }, "where its source is"},
		"no go.mod":   {func(u *updating) { os.Remove(filepath.Join(u.base, "go.mod")) }, "where its source is"},
		"replaced":    {func(u *updating) { u.listed = `{"Version":"v0.1.0","Replace":{"Path":"../x"}}` }, "replaced or is not a release"},
		"not tagged":  {func(u *updating) { u.listed = `{"Version":"v0.1.1-0.20260101000000-abcdefabcdef"}` }, "is not a release"},
		"list failed": {func(u *updating) { u.listed = `{"Version":"v0.1.0","Error":{"Err":"no network"}}` }, "no network"},
		"not json":    {func(u *updating) { u.listed = `go: nothing` }, "could not say"},
	} {
		t.Run(name, func(t *testing.T) {
			u := newUpdating(t)
			c.spoil(u)
			code, output := u.run("astrolab:update --yes")
			if code == 0 {
				t.Fatalf("succeeded:\n%s", output)
			}
			shows(t, output, c.want)
			u.engineKept()
			if len(u.calls) > 1 {
				t.Errorf("calls %q", u.calls)
			}
		})
	}
}

func TestUpdateLeavesAnEngineThatIsNotOurs(t *testing.T) {
	for name, c := range map[string]struct {
		spoil func(u *updating)
		want  string
	}{
		"pinned in the environment": {func(u *updating) { u.env["ASTROLAB_ENGINE_VERSION"] = "0.0.9" }, "ASTROLAB_ENGINE_VERSION is set"},
		"pinned in the settings": {func(u *updating) {
			u.configure = append(u.configure, func(s *astrolab.Settings) { s.Version = "0.0.9" })
		}, "settings set Version 0.0.9"},
		"outside storage": {func(u *updating) {
			u.binary = filepath.Join(u.t.TempDir(), "astrolab")
			if err := os.WriteFile(u.binary, []byte("#!/bin/sh\n"+engineOf("0.0.9")+"\n"), 0o755); err != nil {
				u.t.Fatal(err)
			}
			u.env["ASTROLAB_BINARY"] = u.binary
		}, "not a file of its own"},
		"a link": {func(u *updating) {
			target := filepath.Join(u.t.TempDir(), "astrolab")
			if err := os.Rename(u.binary, target); err != nil {
				u.t.Fatal(err)
			}
			if err := os.Symlink(target, u.binary); err != nil {
				u.t.Fatal(err)
			}
		}, "not a file of its own"},
	} {
		t.Run(name, func(t *testing.T) {
			u := newUpdating(t)
			c.spoil(u)
			_, output := u.run("astrolab:update --yes")
			shows(t, output, "It was not touched", c.want)
			u.engineKept()
			// And the same with nothing newer to get.
			_, output = u.run("astrolab:update --yes")
			shows(t, output, "It was not touched")
			u.engineKept()
		})
	}
}

func TestUpdateLeavesAChecksumThatIsSomebodysChoice(t *testing.T) {
	u := newUpdating(t)
	mine := strings.Repeat("a", 64)
	u.write(filepath.Join(u.base, ".env"), "ASTROLAB_BINARY_SHA256="+mine+"\n")
	code, output := u.run("astrolab:update --yes")
	if code == 0 {
		t.Errorf("the checksum does not match, so this did not all go well:\n%s", output)
	}
	shows(t, output, "Set this in the application's environment:  ASTROLAB_BINARY_SHA256="+u.newSum)
	if got := read(t, filepath.Join(u.base, ".env")); got != "ASTROLAB_BINARY_SHA256="+mine+"\n" {
		t.Errorf(".env: %q", got)
	}
}

func TestUpdateNamesARunningDaemonAndLeavesIt(t *testing.T) {
	u := newUpdating(t)
	dir, err := os.MkdirTemp("", "ast")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(dir)
	socket := filepath.Join(dir, "d.sock")
	listener, err := net.Listen("unix", socket)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	u.env["ASTROLAB_SOCKET"] = socket
	_, output := u.run("astrolab:update --yes")
	shows(t, output, "Restart the engine daemon")
	if _, err := os.Stat(socket); err != nil {
		t.Errorf("the socket is gone: %v", err)
	}
}

func TestTheRealMachine(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/file" {
			http.NotFound(w, r)
			return
		}
		io.WriteString(w, "body")
	}))
	defer server.Close()
	body, err := astrolab.FetchRelease(t.Context(), server.URL+"/file")
	if err != nil {
		t.Fatal(err)
	}
	defer body.Close()
	if got, _ := io.ReadAll(body); string(got) != "body" {
		t.Errorf("fetched %q", got)
	}
	if _, err := astrolab.FetchRelease(t.Context(), server.URL+"/gone"); err == nil {
		t.Error("a 404 was taken for a file")
	}

	// Arguments reach the program as written: no shell reads them.
	var out bytes.Buffer
	if err := astrolab.SystemRun()(t.Context(), t.TempDir(), []string{"echo", "a; false $HOME"}, &out, &out); err != nil || out.String() != "a; false $HOME\n" {
		t.Errorf("%q %v", out.String(), err)
	}
}
