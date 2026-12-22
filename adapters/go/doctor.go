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

func (c *doctorCommand) Run(ctx context.Context, out *console.Console) error {
	s := c.install.settings
	client := From(ctx)

	failures := 0
	fail := func(line string) {
		failures++
		out.Error(line)
	}

	switch err := verifyBinary(s.Binary, s.SHA256); {
	case errors.Is(err, errNoChecksum):
		out.Warn("engine binary: present; ASTROLAB_BINARY_SHA256 is not set, so integrity is unverified")
	case err != nil:
		fail("engine binary: " + err.Error())
	default:
		out.Info("engine binary: present, SHA-256 matches")
	}

	response, err := client.Transport().Send("version", map[string]any{})
	if err != nil {
		fail("engine: unreachable (" + errorCode(err) + ")")
	} else {
		if response.FallbackReason != "" {
			out.Warn("engine: daemon unavailable, answered by the CLI: " + response.FallbackReason)
		}
		found, ok := response.Result["version"].(string)
		if !ok {
			found, ok = response.Result["engine_version"].(string)
		}
		switch {
		case !ok:
			out.Warn("engine version: the engine did not report one")
		case s.Version != "" && found != s.Version:
			fail(fmt.Sprintf("engine version: %s, but ASTROLAB_ENGINE_VERSION pins %s", found, s.Version))
		default:
			out.Info("engine version: " + found + " (via " + response.Transport + ")")
		}
	}

	switch info, err := os.Stat(s.Root); {
	case err != nil || !info.IsDir():
		fail("storage root: does not exist; run astrolab:install")
	case isUnder(c.install.public, s.Root):
		fail("storage root: resolves under the web-served public directory")
	case info.Mode().Perm() != s.DirMode:
		fail(fmt.Sprintf("storage root: mode is %04o, expected %04o", info.Mode().Perm(), s.DirMode))
	default:
		out.Info("storage root: ready")
	}

	expected, err := s.engineConfig()
	if err != nil {
		return err
	}
	switch found, err := os.ReadFile(s.EngineConfig); {
	case errors.Is(err, os.ErrNotExist):
		out.Warn("engine config: astrolab.toml is not written, so the engine uses its defaults; run astrolab:install")
	case err != nil:
		fail("engine config: astrolab.toml could not be read")
	case !bytes.Equal(found, expected):
		out.Warn("engine config: astrolab.toml no longer matches the settings; run astrolab:install --force")
	default:
		out.Info("engine config: astrolab.toml matches the settings")
	}

	if s.Mode != ModeCLI {
		switch info, err := os.Lstat(s.Socket); {
		case err != nil && s.Mode == ModeSocket:
			fail("daemon socket: the mode is daemon but the socket does not exist")
		case err != nil:
			out.Warn("daemon socket: not present; the CLI answers instead")
		case info.Mode().Type() != os.ModeSocket:
			fail("daemon socket: the configured path is not a socket")
		case info.Mode().Perm() != 0o600:
			fail(fmt.Sprintf("daemon socket: mode is %04o, must be 0600", info.Mode().Perm()))
		default:
			out.Info("daemon socket: mode 0600")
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
			out.Info("source " + name + ": base_dir readable")
		}
	}

	if privacy, ok := s.Ingest["privacy"].(map[string]any); ok && privacy["ip_strategy"] == "hash" {
		variable, ok := privacy["hash_key_env"].(string)
		if !ok {
			variable = "ASTROLAB_HASH_KEY"
		}
		if c.install.env(variable) == "" {
			fail("hash key: ip_strategy is hash but " + variable + " is not set")
		}
	}

	if names := client.ReportNames(); len(names) > 0 {
		out.Info("reports: " + strings.Join(names, ", "))
	} else {
		out.Warn("reports: none listed in the package's settings")
	}

	if isExecutable(s.Binary) {
		text, err := engineDoctor(ctx, s.Binary, s.EngineConfig)
		if text != "" {
			out.Line(text)
		}
		if err != nil {
			fail("engine doctor: failed")
		}
	}

	if failures > 0 {
		out.Errorf("doctor: %d failure(s).", failures)
		return console.Exit(1)
	}
	out.Info("doctor: no failures.")
	return nil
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
