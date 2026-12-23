package astrolab

import (
	"context"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"errors"
	"flag"
	"io"
	"os"
	"path/filepath"
	"strings"

	"go.laravel.com/console"
)

// installation is what the commands share. Only Register writes it.
type installation struct {
	settings *Settings
	public   string
	env      func(name string, fallback ...string) string
}

type installCommand struct {
	install *installation
	force   bool
}

func (*installCommand) Name() string { return "astrolab:install" }
func (*installCommand) Description() string {
	return "Write astrolab.toml, create Astrolab's storage and verify the engine binary"
}

func (c *installCommand) Flags(flags *flag.FlagSet) {
	flags.BoolVar(&c.force, "force", false, "Overwrite an existing astrolab.toml")
}

func (c *installCommand) Run(_ context.Context, out *console.Console) error {
	s, public := c.install.settings, c.install.public
	failed := false
	fail := func(message string) {
		out.Error(message)
		failed = true
	}

	dirs := []string{s.Root, s.ExportDir}
	// The binary's directory is Astrolab's own only under the root. Elsewhere it may be one like
	// /usr/local/bin, whose permissions are not ours to change.
	if within(s.Root, filepath.Dir(s.Binary)) {
		dirs = append(dirs, filepath.Dir(s.Binary))
	}
	for _, dir := range dirs {
		// MkdirAll is narrowed by the umask, so the mode is set again.
		if os.MkdirAll(dir, s.DirMode) != nil || os.Chmod(dir, s.DirMode) != nil {
			fail("Could not create a storage directory.")
		}
	}
	if isUnder(public, s.Root) {
		fail("The storage root resolves under the public directory. Move it: it holds raw event data.")
	}

	switch _, statErr := os.Stat(s.EngineConfig); {
	case isUnder(public, filepath.Dir(s.EngineConfig)):
		fail("The engine configuration resolves under the public directory. Move it: it names every path and limit.")
	case statErr == nil && !c.force:
		out.Warn("astrolab.toml exists and was kept. Re-run with --force to regenerate it.")
	default:
		body, err := s.engineConfig()
		if err != nil {
			return err
		}
		if writeFile(s.EngineConfig, body, s.DirMode, s.FileMode) != nil {
			fail("Could not write astrolab.toml.")
		} else {
			out.Info("astrolab.toml written.")
		}
	}

	switch err := verifyBinary(s.Binary, s.SHA256); {
	case errors.Is(err, errNoChecksum):
		out.Warn("ASTROLAB_BINARY_SHA256 is not set: the engine binary's integrity is unverified.")
	case err != nil:
		fail(err.Error())
	default:
		out.Info("Engine binary found and SHA-256 verified.")
	}

	if failed {
		return console.Exit(1)
	}
	return nil
}

// writeFile replaces path through a temporary file in the same directory, so a reader never sees
// half a configuration and the file is never wider than mode.
func writeFile(path string, body []byte, dirMode, mode os.FileMode) error {
	if err := os.MkdirAll(filepath.Dir(path), dirMode); err != nil {
		return err
	}
	temp, err := os.CreateTemp(filepath.Dir(path), ".astrolab-*")
	if err != nil {
		return err
	}
	defer os.Remove(temp.Name()) // a no-op once renamed
	_, writeErr := temp.Write(body)
	if err := errors.Join(writeErr, temp.Chmod(mode), temp.Close()); err != nil {
		return err
	}
	return os.Rename(temp.Name(), path)
}

var errNoChecksum = errors.New("no checksum is configured")

func isExecutable(path string) bool {
	info, err := os.Stat(path)
	return err == nil && info.Mode().IsRegular() && info.Mode().Perm()&0o111 != 0
}

// verifyBinary checks the engine binary. Its errors are safe to print.
func verifyBinary(path, expected string) error {
	if !isExecutable(path) {
		return errors.New("Engine binary not found or not executable (ASTROLAB_BINARY).")
	}
	if expected == "" {
		return errNoChecksum
	}
	unreadable := errors.New("Engine binary could not be read (ASTROLAB_BINARY).")
	file, err := os.Open(path)
	if err != nil {
		return unreadable
	}
	defer file.Close()
	hash := sha256.New()
	if _, err := io.Copy(hash, file); err != nil {
		return unreadable
	}
	actual := hex.EncodeToString(hash.Sum(nil))
	if subtle.ConstantTimeCompare([]byte(actual), []byte(strings.ToLower(expected))) != 1 {
		return errors.New("Engine binary SHA-256 does not match ASTROLAB_BINARY_SHA256. Refusing to trust it.")
	}
	return nil
}

// within reports whether path is root or inside it, as written: neither has to exist.
func within(root, path string) bool {
	relative, err := filepath.Rel(root, path)
	return err == nil && filepath.IsLocal(relative)
}

// isUnder reports whether path resolves to root or inside it. Either missing means no.
func isUnder(root, path string) bool {
	realRoot, rootErr := filepath.EvalSymlinks(root)
	realPath, pathErr := filepath.EvalSymlinks(path)
	if rootErr != nil || pathErr != nil {
		return false
	}
	return strings.HasPrefix(realPath+string(filepath.Separator), realRoot+string(filepath.Separator))
}
