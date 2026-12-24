package astrolab

import (
	"context"
	"io"
)

// Stopped reports whether no background goroutine is running.
func (t *Tracker) Stopped() bool {
	if t.done == nil {
		return true
	}
	select {
	case <-t.done:
		return true
	default:
		return false
	}
}

// UpdateHost stands in for the machine that astrolab:update runs on.
type UpdateHost struct {
	Run             func(ctx context.Context, dir string, argv []string, stdout, stderr io.Writer) error
	Fetch           func(ctx context.Context, url string) (io.ReadCloser, error)
	HasGo, Terminal bool
	Arch            string
}

// UseUpdateHost makes astrolab:update use h until restore is called.
func UseUpdateHost(h UpdateHost) (restore func()) {
	before := newUpdateHost
	newUpdateHost = func() updateHost {
		return updateHost{
			run: h.Run, fetch: h.Fetch, arch: h.Arch,
			hasGo: func() bool { return h.HasGo }, terminal: func() bool { return h.Terminal },
		}
	}
	return func() { newUpdateHost = before }
}

// The real machine, for its own tests.
var (
	FetchRelease = fetchRelease
	SystemRun    = func() func(context.Context, string, []string, io.Writer, io.Writer) error { return systemHost().run }
)
