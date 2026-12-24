package astrolab

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"runtime"
)

// updateHost is what astrolab:update needs from the machine, so that a test can stand in for it.
type updateHost struct {
	// run runs argv in dir, as written: there is no shell.
	run func(ctx context.Context, dir string, argv []string, stdout, stderr io.Writer) error
	// hasGo reports whether the go command is here.
	hasGo func() bool
	// fetch opens a release file.
	fetch func(ctx context.Context, url string) (io.ReadCloser, error)
	// terminal reports whether there is somebody to ask.
	terminal func() bool
	// arch is the release's name for this machine, empty if it has no engine for it.
	arch string
}

// newUpdateHost is replaced by tests.
var newUpdateHost = systemHost

func systemHost() updateHost {
	arch := ""
	if runtime.GOOS == "linux" {
		arch = map[string]string{"amd64": "x86_64", "arm64": "aarch64"}[runtime.GOARCH]
	}
	return updateHost{
		run: func(ctx context.Context, dir string, argv []string, stdout, stderr io.Writer) error {
			command := exec.CommandContext(ctx, argv[0], argv[1:]...)
			command.Dir, command.Stdout, command.Stderr = dir, stdout, stderr
			return command.Run()
		},
		hasGo: func() bool {
			_, err := exec.LookPath("go")
			return err == nil
		},
		fetch: fetchRelease,
		terminal: func() bool {
			// /dev/null is a character device too, and nobody answers from it.
			in, err := os.Stdin.Stat()
			if err != nil || in.Mode()&os.ModeCharDevice == 0 {
				return false
			}
			null, err := os.Stat(os.DevNull)
			return err != nil || !os.SameFile(in, null)
		},
		arch: arch,
	}
}

func fetchRelease(ctx context.Context, url string) (io.ReadCloser, error) {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return nil, err
	}
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		return nil, err
	}
	if response.StatusCode != http.StatusOK {
		response.Body.Close()
		return nil, fmt.Errorf("%s answered %s", url, response.Status)
	}
	return response.Body, nil
}
