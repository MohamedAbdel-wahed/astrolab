package astrolab

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"syscall"
	"time"

	"go.laravel.com/console"
)

// maintenanceCommand is astrolab:compact, aggregate or prune: it asks the engine to do the work
// and reports what it said.
type maintenanceCommand struct{ op, description string }

func (c *maintenanceCommand) Name() string        { return "astrolab:" + c.op }
func (c *maintenanceCommand) Description() string { return c.description }

// Run sends the op. The engine's typed error is returned as it is.
func (c *maintenanceCommand) Run(ctx context.Context, out *console.Console) error {
	response, err := From(ctx).Transport().Send(c.op, map[string]any{})
	if err != nil {
		return err
	}
	out.Info(c.op + " finished (via " + response.Transport + ").")
	if response.FallbackReason != "" {
		out.Warn("Daemon unavailable, used the CLI: " + response.FallbackReason)
	}
	if len(response.Result) > 0 {
		body, err := json.Marshal(response.Result)
		if err != nil {
			return err
		}
		out.Line(string(body))
	}
	return nil
}

// daemonStopTimeout is how long a stopping daemon has to remove its socket before it is killed.
const daemonStopTimeout = 10 * time.Second

type daemonCommand struct{ install *installation }

func (*daemonCommand) Name() string { return "astrolab:daemon" }
func (*daemonCommand) Description() string {
	return "Run the Astrolab engine daemon in the foreground"
}

// LongRunning marks a command that runs until it is stopped.
func (*daemonCommand) LongRunning() bool { return true }

func (c *daemonCommand) Run(ctx context.Context, out *console.Console) error {
	s := c.install.settings
	if !isExecutable(s.Binary) {
		return errors.New("The Astrolab engine binary is missing or not executable. Run astrolab:install.")
	}
	// The daemon is told which configuration to read. An argument slice: there is no shell.
	args := []string{"daemon"}
	if _, err := os.Stat(s.EngineConfig); err == nil {
		args = append(args, "--config", s.EngineConfig)
	}
	child := exec.CommandContext(ctx, s.Binary, args...)
	child.Stdout, child.Stderr = out.Stdout(), out.Stderr()
	child.Cancel = func() error { return child.Process.Signal(syscall.SIGTERM) }
	child.WaitDelay = daemonStopTimeout

	err := child.Run()
	if ctx.Err() != nil {
		return nil // stopped as asked
	}
	if err != nil {
		return errors.New("The Astrolab engine daemon exited with a failure status.")
	}
	return nil
}
