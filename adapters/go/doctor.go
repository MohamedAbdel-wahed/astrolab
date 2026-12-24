package astrolab

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"maps"
	"os"
	"os/exec"
	"slices"
	"strings"
	"time"

	"go.laravel.com/console"
)

// doctorCommand is astrolab:doctor. It checks what only the application can see, then runs
// `astrolab doctor`, which owns the checks on sources, limits, privacy and permissions.
type doctorCommand struct{ install *installation }

func (*doctorCommand) Name() string { return "astrolab:doctor" }
func (*doctorCommand) Description() string {
	return "Check the engine, storage, socket, sources and reports"
}

// The results of one check.
const (
	checkPass = "PASS"
	checkWarn = "WARN"
	checkFail = "FAIL"
	// engineCheck is the name of the check whose message is the engine's own report.
	engineCheck = "engine doctor"
)

// A check is one thing astrolab:doctor looks at.
type check struct{ status, name, message string }

func (c *doctorCommand) Run(ctx context.Context, out *console.Console) error {
	checks, err := c.install.check(ctx, From(ctx).Transport(), From(ctx).ReportNames())
	if err != nil {
		return err
	}
	failures := 0
	for _, one := range checks {
		line := one.name + ": " + one.message
		switch {
		case one.name == engineCheck:
			if one.message != "" {
				out.Line(one.message)
			}
			if one.status == checkFail {
				failures++
				out.Error("engine doctor: failed")
			}
		case one.status == checkFail:
			failures++
			out.Error(line)
		case one.status == checkWarn:
			out.Warn(line)
		default:
			out.Info(line)
		}
	}
	if failures > 0 {
		out.Errorf("doctor: %d failure(s).", failures)
		return console.Exit(1)
	}
	out.Info("doctor: no failures.")
	return nil
}

// check looks at everything, for the command and the dashboard's health page.
func (install *installation) check(ctx context.Context, engine Transport, reports []string) ([]check, error) {
	s := install.settings

	var checks []check
	add := func(status, line string) {
		name, message, found := strings.Cut(line, ": ")
		if !found {
			name, message = "astrolab", line
		}
		checks = append(checks, check{status, name, message})
	}
	pass := func(line string) { add(checkPass, line) }
	warn := func(line string) { add(checkWarn, line) }
	fail := func(line string) { add(checkFail, line) }

	switch err := verifyBinary(s.Binary, s.SHA256); {
	case errors.Is(err, errNoChecksum):
		warn("engine binary: present; ASTROLAB_BINARY_SHA256 is not set, so integrity is unverified")
	case err != nil:
		fail("engine binary: " + err.Error())
	default:
		pass("engine binary: present, SHA-256 matches")
	}

	response, err := engine.Send("version", map[string]any{})
	if err != nil {
		fail("engine: unreachable (" + errorCode(err) + ")")
	} else {
		if response.FallbackReason != "" {
			warn("engine: daemon unavailable, answered by the CLI: " + response.FallbackReason)
		}
		found, ok := response.Result["version"].(string)
		if !ok {
			found, ok = response.Result["engine_version"].(string)
		}
		switch {
		case !ok:
			warn("engine version: the engine did not report one")
		case s.Version != "" && found != s.Version:
			fail(fmt.Sprintf("engine version: %s, but ASTROLAB_ENGINE_VERSION pins %s", found, s.Version))
		default:
			pass("engine version: " + found + " (via " + response.Transport + ")")
		}
	}

	switch info, err := os.Stat(s.Root); {
	case err != nil || !info.IsDir():
		fail("storage root: does not exist; run astrolab:install")
	case isUnder(install.public, s.Root):
		fail("storage root: resolves under the web-served public directory")
	case info.Mode().Perm() != s.DirMode:
		fail(fmt.Sprintf("storage root: mode is %04o, expected %04o", info.Mode().Perm(), s.DirMode))
	default:
		pass("storage root: ready")
	}

	expected, err := s.engineConfig()
	if err != nil {
		return nil, err
	}
	switch found, err := os.ReadFile(s.EngineConfig); {
	case errors.Is(err, os.ErrNotExist):
		warn("engine config: astrolab.toml is not written, so the engine uses its defaults; run astrolab:install")
	case err != nil:
		fail("engine config: astrolab.toml could not be read")
	case !bytes.Equal(found, expected):
		warn("engine config: astrolab.toml no longer matches the settings; run astrolab:install --force")
	default:
		pass("engine config: astrolab.toml matches the settings")
	}

	if s.Mode != ModeCLI {
		switch info, err := os.Lstat(s.Socket); {
		case err != nil && s.Mode == ModeSocket:
			fail("daemon socket: the mode is daemon but the socket does not exist")
		case err != nil:
			warn("daemon socket: not present; the CLI answers instead")
		case info.Mode().Type() != os.ModeSocket:
			fail("daemon socket: the configured path is not a socket")
		case info.Mode().Perm() != 0o600:
			fail(fmt.Sprintf("daemon socket: mode is %04o, must be 0600", info.Mode().Perm()))
		default:
			pass("daemon socket: mode 0600")
		}
	}

	for _, name := range slices.Sorted(maps.Keys(s.Sources)) {
		dir := s.Sources[name].BaseDir
		if dir == "" {
			continue
		}
		if _, err := os.ReadDir(dir); err != nil {
			fail("source " + name + ": base_dir does not exist or is not readable")
		} else {
			pass("source " + name + ": base_dir readable")
		}
	}

	if privacy, ok := s.Ingest["privacy"].(map[string]any); ok && privacy["ip_strategy"] == "hash" {
		variable, ok := privacy["hash_key_env"].(string)
		if !ok {
			variable = "ASTROLAB_HASH_KEY"
		}
		if install.env(variable) == "" {
			fail("hash key: ip_strategy is hash but " + variable + " is not set")
		}
	}

	if names := reports; len(names) > 0 {
		pass("reports: " + strings.Join(names, ", "))
	} else {
		warn("reports: none listed in the package's settings")
	}

	if isExecutable(s.Binary) {
		text, err := engineDoctor(ctx, s.Binary, s.EngineConfig)
		status := checkPass
		if err != nil {
			status = checkFail
		}
		checks = append(checks, check{status, engineCheck, text})
	}
	return checks, nil
}

// engineDoctor runs `astrolab doctor`, whose report never contains an absolute path.
func engineDoctor(parent context.Context, binary, config string) (string, error) {
	ctx, cancel := context.WithTimeout(parent, 30*time.Second)
	defer cancel()
	args := []string{"doctor"}
	if _, err := os.Stat(config); err == nil {
		args = append(args, "--config", config)
	}
	out, err := exec.CommandContext(ctx, binary, args...).Output()
	return strings.TrimSpace(string(out)), err
}
