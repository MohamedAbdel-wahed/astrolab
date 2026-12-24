package astrolab

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"

	"go.laravel.com/config"
	"go.laravel.com/console"
)

const modulePath = "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"

var (
	releaseTag    = regexp.MustCompile(`^v\d+\.\d+\.\d+$`)
	toolchainLine = regexp.MustCompile(`(?m)\n*^toolchain[ \t][^\n]*`)
	goLine        = regexp.MustCompile(`(?m)^go[ \t][^\n]*`)
)

// updateCommand is astrolab:update. It updates the module, then builds the application and runs
// itself again, so that the new code brings the engine and astrolab.toml up to date. Every step
// can be run again after an interruption.
type updateCommand struct {
	install     *installation
	yes, dryRun bool
	after       string
}

func (*updateCommand) Name() string { return "astrolab:update" }
func (*updateCommand) Description() string {
	return "Update Astrolab: the module, the engine binary and astrolab.toml"
}

func (c *updateCommand) Flags(flags *flag.FlagSet) {
	flags.BoolVar(&c.yes, "yes", false, "Do not ask")
	flags.BoolVar(&c.dryRun, "dry-run", false, "Show what would be done and change nothing")
	flags.StringVar(&c.after, "after", "", "Internal: the version before the update; set by the command itself")
}

func (c *updateCommand) Run(ctx context.Context, out *console.Console) error {
	host := newUpdateHost()
	if c.after != "" {
		return c.finish(ctx, out, host, c.after)
	}
	return c.start(ctx, out, host)
}

// module is what `go list -m -u -json` says of this package's module.
type module struct {
	Version string
	Update  *struct{ Version string }
	Replace *struct{ Path string }
	Error   *struct{ Err string }
}

// list asks the go command for the installed version and, with "-u", a newer one.
func (c *updateCommand) list(ctx context.Context, host updateHost, flags ...string) (module, error) {
	var found module
	var stdout, stderr bytes.Buffer
	argv := append(append([]string{"go", "list", "-m"}, flags...), "-json", modulePath)
	if err := host.run(ctx, c.install.base, argv, &stdout, &stderr); err != nil {
		return found, fmt.Errorf("%s", strings.TrimSpace(stderr.String()+" "+err.Error()))
	}
	if err := json.Unmarshal(stdout.Bytes(), &found); err != nil {
		return found, err
	}
	if found.Error != nil {
		return found, errors.New(found.Error.Err)
	}
	return found, nil
}

// start runs in the installed version: look, ask once, update the module.
func (c *updateCommand) start(ctx context.Context, out *console.Console, host updateHost) error {
	if _, err := os.Stat(filepath.Join(c.install.base, "go.mod")); err != nil || !host.hasGo() {
		out.Warn("There is no go.mod or no go command here, so this application was built somewhere else.")
		out.Line("Run astrolab:update where its source is, then build and deploy. Nothing was changed.")
		return console.Exit(1)
	}
	installed, err := c.list(ctx, host, "-u")
	if err != nil {
		out.Error("The go command could not say which version is the newest. Nothing was changed.")
		out.Line(err.Error())
		return console.Exit(1)
	}
	if installed.Replace != nil || !releaseTag.MatchString(installed.Version) {
		out.Error(fmt.Sprintf("The installed module is replaced or is not a release (%q), so there is nothing to update it to. Nothing was changed.", installed.Version))
		return console.Exit(1)
	}
	latest := installed.Version
	if installed.Update != nil && releaseTag.MatchString(installed.Update.Version) {
		latest = installed.Update.Version
	}
	newer := latest != installed.Version

	out.Line("Installed: " + installed.Version + "    Newest: " + latest)
	var plan []string
	if newer {
		plan = []string{
			"go get " + modulePath + "@" + latest,
			"build the application, bring the engine binary and astrolab.toml up to that version, then run astrolab:doctor",
		}
	} else {
		plan = c.pending(ctx)
	}
	if len(plan) == 0 {
		out.Info("Astrolab is up to date, and so are the engine and the configuration.")
		if state := c.install.engineState(ctx); state.elsewhere != "" && state.found != state.wanted {
			leftForYou(out, []string{engineElsewhere(state)})
		}
		return (&doctorCommand{install: c.install}).Run(ctx, out)
	}
	if !newer {
		out.Info("The module is up to date; the rest is not.")
	}
	out.Line("This will:")
	for _, step := range plan {
		out.Line("  - " + step)
	}

	if c.dryRun {
		out.Info("Dry run: nothing was changed.")
		return nil
	}
	if !c.yes {
		if !host.terminal() {
			out.Warn("There is no terminal to ask on. Run it again with --yes. Nothing was changed.")
			return console.Exit(1)
		}
		// The fallback is no: it is also the answer under --no-interaction.
		agreed, err := out.Confirm(ctx, "Update now?", false)
		if err != nil {
			return err
		}
		if !agreed {
			out.Line("Nothing was changed.")
			return console.Exit(1)
		}
	}

	return c.apply(ctx, out, host, installed.Version, latest)
}

// apply updates the module if there is a newer one, builds the application, and has the new build
// finish. A module that cannot be had or built leaves go.mod and go.sum as they were.
func (c *updateCommand) apply(ctx context.Context, out *console.Console, host updateHost, installed, latest string) error {
	base := c.install.base
	files := map[string][]byte{} // nil: there was none
	for _, name := range []string{"go.mod", "go.sum"} {
		path := filepath.Join(base, name)
		body, err := os.ReadFile(path)
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		files[path] = body
	}
	restore := func() {
		for path, body := range files {
			var err error
			if body == nil {
				err = os.Remove(path)
			} else if now, _ := os.ReadFile(path); !bytes.Equal(now, body) {
				err = rewrite(path, body)
			}
			if err != nil && !errors.Is(err, os.ErrNotExist) {
				out.Error("Could not put back " + path + ": restore it from version control.")
			}
		}
	}

	if latest != installed {
		out.Line("Running go get; this can take a minute.")
		var said bytes.Buffer
		if err := host.run(ctx, base, []string{"go", "get", modulePath + "@" + latest}, &said, &said); err != nil {
			restore()
			out.Error("The go command did not update the module, and go.mod and go.sum are as they were. This is what it said:")
			out.Line(strings.TrimSpace(said.String() + "\n" + err.Error()))
			return console.Exit(1)
		}
		if err := keepToolchain(filepath.Join(base, "go.mod"), files[filepath.Join(base, "go.mod")]); err != nil {
			restore()
			return err
		}
	}

	dir, err := os.MkdirTemp("", "astrolab-update-")
	if err != nil {
		restore()
		return err
	}
	defer os.RemoveAll(dir)
	application := filepath.Join(dir, "app")
	out.Line("Building the application.")
	var said bytes.Buffer
	if err := host.run(ctx, base, []string{"go", "build", "-o", application, "."}, &said, &said); err != nil {
		restore()
		out.Error("The application does not build, so nothing was changed. This is what go said:")
		out.Line(strings.TrimSpace(said.String() + "\n" + err.Error()))
		return console.Exit(1)
	}
	if err := host.run(ctx, base, []string{application, c.Name(), "--after=" + installed}, out.Stdout(), out.Stderr()); err != nil {
		out.Error("The update did not finish. Run astrolab:update again.")
		return console.Exit(1)
	}
	return nil
}

// keepToolchain gives go.mod the toolchain line it had before: go get may add, move or drop it.
func keepToolchain(path string, before []byte) error {
	after, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	had := toolchainLine.Find(before)
	if bytes.Equal(bytes.TrimLeft(had, "\n"), bytes.TrimLeft(toolchainLine.Find(after), "\n")) {
		return nil
	}
	body := toolchainLine.ReplaceAll(after, nil)
	if had != nil {
		at := goLine.FindIndex(body)
		if at == nil {
			return errors.New("go.mod has no go line")
		}
		body = append(body[:at[1]:at[1]], append([]byte("\n\n"+strings.TrimLeft(string(had), "\n")), body[at[1]:]...)...)
	}
	return rewrite(path, body)
}

// pending is what the installed version still lacks, for an application whose module is current.
func (c *updateCommand) pending(ctx context.Context) []string {
	var plan []string
	if state := c.install.engineState(ctx); state.needsDownload() {
		plan = append(plan, fmt.Sprintf("download engine %s (now: %s)", state.wanted, state.foundText()))
	}
	s := c.install.settings
	want, err := s.engineConfig()
	have, _ := os.ReadFile(s.EngineConfig)
	if err == nil && !bytes.Equal(want, have) {
		plan = append(plan, "write astrolab.toml again")
	}
	return plan
}

func engineElsewhere(state engineState) string {
	return fmt.Sprintf("This version wants engine %s (yours: %s). It was not touched, because %s: put %s where ASTROLAB_BINARY points.",
		state.wanted, state.foundText(), state.elsewhere, state.wanted)
}

func leftForYou(out *console.Console, left []string) {
	if len(left) == 0 {
		return
	}
	out.Line("Left for you:")
	for _, line := range left {
		out.Line("  - " + line)
	}
}

// finish runs in the new version: the engine, astrolab.toml, doctor, the summary.
func (c *updateCommand) finish(ctx context.Context, out *console.Console, host updateHost, before string) error {
	s := c.install.settings
	var changed, left []string
	failed := false

	installed := before
	if found, err := c.list(ctx, host); err == nil && found.Version != "" {
		installed = found.Version
	}
	if installed != before {
		changed = append(changed, fmt.Sprintf("module %s → %s", before, installed))
		left = append(left, "Build the application again and restart it: the one that is running is still the old one.")
	}

	state := c.install.engineState(ctx)
	switch {
	case state.needsDownload():
		placed, err := c.install.replaceEngine(ctx, host, filepath.Join(c.install.base, ".env"))
		if err != nil {
			failed = true
			left = append(left, "The engine was not updated: "+err.Error()+". The old one is still in place; run astrolab:update again.")
			break
		}
		changed = append(changed, fmt.Sprintf("engine %s → %s, SHA-256 checked", state.foundText(), state.wanted))
		// This process read the settings before .env changed.
		inherited := c.install.env("ASTROLAB_BINARY_SHA256")
		if placed.recorded && (s.SHA256 == "" || strings.EqualFold(s.SHA256, placed.old) || s.SHA256 == placed.sha) &&
			(inherited == "" || strings.EqualFold(inherited, placed.old) || inherited == placed.sha) {
			s.SHA256 = placed.sha
		} else {
			left = append(left, "Set this in the application's environment:  ASTROLAB_BINARY_SHA256="+placed.sha)
		}
		if _, err := os.Stat(s.Socket); err == nil {
			left = append(left, "Restart the engine daemon (astrolab:daemon): it still runs the old engine.")
		}
	case state.elsewhere != "" && state.found != state.wanted:
		left = append(left, engineElsewhere(state))
	}

	// astrolab:install writes astrolab.toml and checks the binary.
	if err := (&installCommand{install: c.install, force: true}).Run(ctx, out); err != nil {
		failed = true
		left = append(left, "astrolab:install reported a problem above; fix it, then run astrolab:install --force.")
	}
	if err := (&doctorCommand{install: c.install}).Run(ctx, out); err != nil {
		failed = true
		left = append(left, "Fix what astrolab:doctor reports above, then run it again.")
	}

	headline := "Astrolab is at " + installed
	if failed {
		headline += ", but not everything went well"
	}
	out.Line(headline + ".")
	if len(changed) == 0 {
		out.Line("Changed: nothing")
	} else {
		out.Line("Changed:")
		for _, line := range changed {
			out.Line("  - " + line)
		}
	}
	leftForYou(out, left)
	c.dashboard(ctx, out)

	if failed {
		return console.Exit(1)
	}
	return nil
}

// dashboard says where the pages are.
func (c *updateCommand) dashboard(ctx context.Context, out *console.Console) {
	s := c.install.settings
	if !s.dashboardOn() {
		out.Line("The dashboard is off.")
		return
	}
	root := config.From(ctx).App.URL
	if s.Dashboard.Domain != "" {
		scheme, _, found := strings.Cut(root, "://")
		if !found {
			scheme = "https"
		}
		root = scheme + "://" + s.Dashboard.Domain
	}
	out.Line("Dashboard: " + strings.TrimRight(root, "/") + "/" + s.Dashboard.Path)
}
