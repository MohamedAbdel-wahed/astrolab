package astrolab

import (
	"bufio"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

const (
	// engineVersion is the engine this module was released with.
	engineVersion = "0.1.0"
	releaseURL    = "https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/download/v"
	// maxDownload is far above the size of an engine, and stops a disk from being filled.
	maxDownload     = 200 << 20
	downloadTimeout = 10 * time.Minute
)

// engineState is the installed engine beside the one this module wants.
type engineState struct {
	// wanted is engineVersion; found is what the binary says, empty when it cannot.
	wanted, found string
	// elsewhere says why the engine is not ours to replace; empty when it is.
	elsewhere string
}

func (e engineState) needsDownload() bool { return e.elsewhere == "" && e.found != e.wanted }

func (e engineState) foundText() string {
	if e.found == "" {
		return "none"
	}
	return e.found
}

func (install *installation) engineState(ctx context.Context) engineState {
	s := install.settings
	state := engineState{wanted: engineVersion}
	if isExecutable(s.Binary) {
		cli := NewCLITransport(s.Binary)
		if response, err := sendContext(ctx, cli, "version", map[string]any{}); err == nil {
			state.found = text(response.Result["version"])
			if state.found == "" {
				state.found = text(response.Result["engine_version"])
			}
		}
	}

	info, err := os.Lstat(s.Binary)
	switch {
	case install.env("ASTROLAB_ENGINE_VERSION") != "":
		state.elsewhere = "ASTROLAB_ENGINE_VERSION is set"
	case s.Version != engineVersion:
		state.elsewhere = "the package's settings set Version " + s.Version
	case !within(install.home, s.Binary) || (err == nil && info.Mode()&os.ModeSymlink != 0):
		state.elsewhere = "ASTROLAB_BINARY is not a file of its own under storage/astrolab"
	}
	return state
}

type replaced struct {
	sha, old string
	// recorded is true when .env now holds sha.
	recorded bool
}

// replaceEngine downloads the wanted engine, checks it against SHA256SUMS, puts it in place and
// records its checksum in envFile if the value there is the old binary's. On an error the old
// binary is still in place.
func (install *installation) replaceEngine(ctx context.Context, host updateHost, envFile string) (replaced, error) {
	var none replaced
	if host.arch == "" {
		return none, errors.New("there is an engine for Linux on x86_64 or aarch64 only")
	}
	ctx, cancel := context.WithTimeout(ctx, downloadTimeout)
	defer cancel()

	binary := install.settings.Binary
	temp := filepath.Join(filepath.Dir(binary), ".download")
	// What an interrupted run left behind.
	if err := errors.Join(os.RemoveAll(temp), os.MkdirAll(temp, install.settings.DirMode)); err != nil {
		return none, fmt.Errorf("could not create %s: %w", temp, err)
	}
	defer os.RemoveAll(temp)

	name := "astrolab-" + engineVersion + "-linux-" + host.arch
	for _, file := range []string{name, "SHA256SUMS"} {
		url := releaseURL + engineVersion + "/" + file
		if err := download(ctx, host, url, filepath.Join(temp, file)); err != nil {
			return none, fmt.Errorf("could not download %s: %w", url, err)
		}
	}
	downloaded := filepath.Join(temp, name)
	sha, err := fileSum(downloaded)
	if err != nil {
		return none, err
	}
	if listed := listedSum(filepath.Join(temp, "SHA256SUMS"), name); listed != sha {
		return none, errors.New("the downloaded engine does not match SHA256SUMS; it was deleted")
	}
	old, err := fileSum(binary)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return none, err
	}
	if err := os.Chmod(downloaded, 0o755); err != nil {
		return none, errors.New("could not make the engine executable")
	}

	// .env first: interrupted between the two, the next run finds the old binary, replaces it, and
	// .env is already right.
	before, recorded := recordSum(envFile, old, sha)
	if err := os.Rename(downloaded, binary); err != nil {
		if before != nil {
			_ = rewrite(envFile, before)
		}
		return none, fmt.Errorf("could not put the engine at %s: %w", binary, err)
	}
	return replaced{sha: sha, old: old, recorded: recorded}, nil
}

func download(ctx context.Context, host updateHost, url, path string) error {
	body, err := host.fetch(ctx, url)
	if err != nil {
		return err
	}
	defer body.Close()
	file, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return err
	}
	n, err := io.Copy(file, io.LimitReader(body, maxDownload+1))
	if err == nil && n > maxDownload {
		err = errors.New("the file is too large")
	}
	return errors.Join(err, file.Close())
}

func fileSum(path string) (string, error) {
	file, err := os.Open(path)
	if err != nil {
		return "", err
	}
	defer file.Close()
	hash := sha256.New()
	if _, err := io.Copy(hash, file); err != nil {
		return "", err
	}
	return hex.EncodeToString(hash.Sum(nil)), nil
}

// listedSum is the checksum that a SHA256SUMS file gives for name.
func listedSum(path, name string) string {
	file, err := os.Open(path)
	if err != nil {
		return ""
	}
	defer file.Close()
	lines := bufio.NewScanner(file)
	for lines.Scan() {
		if fields := strings.Fields(lines.Text()); len(fields) == 2 && strings.TrimPrefix(fields[1], "*") == name {
			return fields[0]
		}
	}
	return ""
}

var sumLine = regexp.MustCompile(`(?m)^ASTROLAB_BINARY_SHA256=([^\r\n]*)`)

// recordSum puts sha in the checksum line of envFile. A value that is not the old binary's is
// somebody's choice and is left. It returns the earlier contents if it wrote.
func recordSum(envFile, old, sha string) (before []byte, recorded bool) {
	contents, err := os.ReadFile(envFile)
	if err != nil {
		return nil, false
	}
	lines := sumLine.FindAllSubmatch(contents, -1)
	if len(lines) == 0 {
		return nil, false
	}
	have := strings.ToLower(strings.Trim(string(lines[len(lines)-1][1]), "\"' \t"))
	switch {
	case have == sha:
		return nil, true
	case have != "" && have != old:
		return nil, false
	}
	if rewrite(envFile, sumLine.ReplaceAll(contents, []byte("ASTROLAB_BINARY_SHA256="+sha))) != nil {
		return nil, false
	}
	return contents, true
}

// rewrite replaces an existing file, keeping its mode. A link is followed, not replaced.
func rewrite(path string, body []byte) error {
	real, err := filepath.EvalSymlinks(path)
	if err != nil {
		return err
	}
	info, err := os.Stat(real)
	if err != nil {
		return err
	}
	return writeFile(real, body, 0o750, info.Mode().Perm())
}
