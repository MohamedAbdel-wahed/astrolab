package astrolab

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"syscall"
	"time"

	"go.laravel.com/console"
)

// pruneCommand is astrolab:prune, the maintenance command that can also just look.
type pruneCommand struct {
	maintenanceCommand
	settings *Settings
	dryRun   bool
}

func (c *pruneCommand) Flags(flags *flag.FlagSet) {
	flags.BoolVar(&c.dryRun, "dry-run", false, "Report what would be deleted, and delete nothing")
}

func (c *pruneCommand) Run(ctx context.Context, out *console.Console) error {
	days, err := c.settings.retention()
	if err != nil {
		return err
	}
	payload := map[string]any{"dry_run": c.dryRun}
	for key, n := range days {
		payload[key] = n
	}
	err = c.send(ctx, out, payload)
	return explainPruneRefusal(err)
}

// explainPruneRefusal says what to do when the engine would not prune. Only the reason
// retention_mismatch means that the retention differs: any other invalid_request, and the
// binary's usage_error, come from an engine that does not know what this package sends.
func explainPruneRefusal(err error) error {
	var refused *EngineError
	if !errors.As(err, &refused) || (refused.Code != CodeInvalidRequest && refused.Code != CodeUsageError) {
		return err
	}
	if refused.Code == CodeInvalidRequest && refused.Details["reason"] == "retention_mismatch" {
		return fmt.Errorf("Nothing was deleted: the engine's retention differs from the application's settings. "+
			"Run astrolab:install --force, and restart the daemon if one runs: %w", err)
	}
	return fmt.Errorf("Nothing was deleted: the engine binary does not fit this package. Update the engine "+
		"(astrolab:doctor shows what is installed), and restart the daemon if one runs: %w", err)
}

// maintenanceCommand is astrolab:compact, aggregate or prune: it asks the engine to do the work
// and reports what it said.
type maintenanceCommand struct{ op, description string }

func (c *maintenanceCommand) Name() string        { return "astrolab:" + c.op }
func (c *maintenanceCommand) Description() string { return c.description }

// Run sends the op. The engine's typed error is returned, wrapped where it is explained. When ctx
// ends the command stops waiting; a daemon goes on with what it started.
func (c *maintenanceCommand) Run(ctx context.Context, out *console.Console) error {
	return c.send(ctx, out, map[string]any{})
}

func (c *maintenanceCommand) send(ctx context.Context, out *console.Console, payload map[string]any) error {
	response, err := sendContext(ctx, From(ctx).Transport(), c.op, payload)
	if errors.Is(err, &EngineError{Code: CodeCompactionLocked}) {
		return fmt.Errorf("Another compaction or prune is running, so this one did nothing: %w", err)
	}
	if err != nil {
		return err
	}
	out.Info(c.op + " finished (via " + response.Transport + ").")
	if response.FallbackReason != "" {
		out.Warn("Daemon unavailable, used the CLI: " + response.FallbackReason)
	}
	var lines []string
	switch c.op {
	case "compact":
		lines = describeCompaction(response.Result)
	case "prune":
		lines = describePrune(response.Result, payload["dry_run"] == true)
	}
	if lines != nil {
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

// reportCounts reads the named counts of an engine report. It reports false for a result that
// does not hold them all.
func reportCounts(report map[string]any, keys ...string) (map[string]int64, bool) {
	counts := map[string]int64{}
	for _, key := range keys {
		n, ok := integer(report[key])
		if !ok {
			return nil, false
		}
		counts[key] = n
	}
	return counts, true
}

// quantity is "1 part" or "2 parts".
func quantity(n int64, noun string) string {
	if n != 1 {
		noun += "s"
	}
	return fmt.Sprintf("%d %s", n, noun)
}

// describePrune puts the engine's prune report in words. It returns nil for a result that is not
// one. The report does not say whether it was a dry run: the request does.
func describePrune(report map[string]any, dryRun bool) []string {
	counts, ok := reportCounts(report, "raw_deleted", "raw_kept", "parts_deleted", "bytes_freed", "days_expired")
	if !ok {
		return nil
	}
	var lines []string
	deleted, expired, kept, nothing := "Deleted", "Days expired", "were kept", "Nothing was deleted."
	if dryRun {
		lines = []string{"Dry run: nothing was deleted."}
		deleted, expired, kept, nothing = "Would delete", "Days that would expire", "would be kept", "Nothing would be deleted."
	}
	if counts["raw_deleted"] == 0 && counts["parts_deleted"] == 0 {
		lines = append(lines, nothing)
	} else {
		lines = append(lines, fmt.Sprintf("%s %s and %s, freeing %s.", deleted,
			quantity(counts["raw_deleted"], "raw file"), quantity(counts["parts_deleted"], "part"),
			quantity(counts["bytes_freed"], "byte")))
	}
	if counts["days_expired"] > 0 {
		lines = append(lines, fmt.Sprintf("%s: %d.", expired, counts["days_expired"]))
	}
	if counts["raw_kept"] > 0 {
		lines = append(lines, fmt.Sprintf("Raw files past retention that %s: %d (not fully compacted, changed, or busy).",
			kept, counts["raw_kept"]))
	}
	return lines
}

// describeCompaction puts the engine's compaction report in words. It returns nil for a result
// that is not one.
func describeCompaction(report map[string]any) []string {
	counts, ok := reportCounts(report,
		"raw_files", "parts_written", "rows", "skipped_lines", "bytes_read", "orphans_removed", "restarted_files")
	if !ok {
		return nil
	}
	some := func(key, noun string) string { return quantity(counts[key], noun) }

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
