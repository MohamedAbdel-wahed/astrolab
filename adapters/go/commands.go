package astrolab

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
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

// Run sends the op. The engine's typed error is returned, wrapped where it is explained. When ctx
// ends the command stops waiting; a daemon goes on with what it started.
func (c *maintenanceCommand) Run(ctx context.Context, out *console.Console) error {
	response, err := sendContext(ctx, From(ctx).Transport(), c.op, map[string]any{})
	if errors.Is(err, &EngineError{Code: CodeCompactionLocked}) {
		return fmt.Errorf("Another compaction is running, so this one did nothing: %w", err)
	}
	if err != nil {
		return err
	}
	out.Info(c.op + " finished (via " + response.Transport + ").")
	if response.FallbackReason != "" {
		out.Warn("Daemon unavailable, used the CLI: " + response.FallbackReason)
	}
	if lines := describeCompaction(response.Result); c.op == "compact" && lines != nil {
		for _, line := range lines {
			out.Line(line)
		}
		return nil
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

// describeCompaction puts the engine's compaction report in words. It returns nil for a result
// that is not one.
func describeCompaction(report map[string]any) []string {
	counts := map[string]int64{}
	for _, key := range []string{
		"raw_files", "parts_written", "rows", "skipped_lines", "bytes_read", "orphans_removed", "restarted_files",
	} {
		n, ok := integer(report[key])
		if !ok {
			return nil
		}
		counts[key] = n
	}
	some := func(key, noun string) string {
		if counts[key] != 1 {
			noun += "s"
		}
		return fmt.Sprintf("%d %s", counts[key], noun)
	}

	lines := []string{"Nothing to compact."}
	if counts["raw_files"] > 0 {
		lines[0] = fmt.Sprintf("Compacted %s from %s into %s (%s read).",
			some("rows", "row"), some("raw_files", "raw file"), some("parts_written", "part"), some("bytes_read", "byte"))
	}
	if counts["skipped_lines"] > 0 {
		lines = append(lines, "Skipped "+some("skipped_lines", "line")+" that held no event.")
	}
	if counts["restarted_files"] > 0 {
		lines = append(lines, "Read "+some("restarted_files", "rewritten raw file")+" again from the start.")
	}
	if counts["orphans_removed"] > 0 {
		lines = append(lines, "Removed "+some("orphans_removed", "leftover file")+" of an interrupted run.")
	}
	return lines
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
