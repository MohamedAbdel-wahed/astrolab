package astrolab

import (
	"bytes"
	"context"
	"errors"
	"os"
	"os/exec"
	"strconv"
	"strings"
	"time"
)

// CLITransport runs the engine binary as a child process.
//
// Two rules, both from docs/security-and-limits.md §6: the command is an ARGUMENT SLICE, so no
// shell ever parses it, and the payload goes on STDIN, so a spec never appears in `ps`, in shell
// history or in an audit log.
type CLITransport struct {
	// Binary is the engine binary's path.
	Binary string
	// ConfigPath, when it names an existing file, is passed as --config so the engine never
	// decides from its working directory which configuration applies. A path that does not
	// exist is NOT passed: the engine treats an explicit missing file as a hard error.
	ConfigPath string
	// Timeout bounds the child process.
	Timeout time.Duration
	// MaintenanceTimeout bounds it for compact, aggregate and prune. Zero means one hour.
	MaintenanceTimeout time.Duration
	// MaxResponseBytes caps the output read from the child.
	MaxResponseBytes int
}

// NewCLITransport returns a transport with the documented defaults.
func NewCLITransport(binary string) *CLITransport {
	return &CLITransport{
		Binary: binary, Timeout: 6 * time.Second, MaintenanceTimeout: maintenanceTimeout,
		MaxResponseBytes: DefaultMaxResponseBytes,
	}
}

// Send runs one child process for one request.
func (t *CLITransport) Send(op string, payload map[string]any) (*Response, error) {
	return t.SendContext(context.Background(), op, payload)
}

// SendContext is Send, but stops the child process when ctx ends.
func (t *CLITransport) SendContext(parent context.Context, op string, payload map[string]any) (*Response, error) {
	args, stdin, err := t.commandFor(op, payload)
	if err != nil {
		return nil, err
	}

	info, statErr := os.Stat(t.Binary)
	if statErr != nil || info.IsDir() || info.Mode().Perm()&0111 == 0 {
		return nil, &UnavailableError{Message: "the Astrolab engine binary is missing or not executable (engine.binary)."}
	}

	timeout := t.Timeout
	if timeout <= 0 {
		timeout = 6 * time.Second
	}
	if maintenance(op) {
		if timeout = t.MaintenanceTimeout; timeout <= 0 {
			timeout = maintenanceTimeout
		}
	}
	if parent.Err() != nil {
		return nil, stopped(parent, false)
	}
	ctx, cancel := context.WithTimeout(parent, timeout)
	defer cancel()

	// exec.CommandContext takes the argument slice directly: there is no shell, so a hostile
	// character in a path or a spec is data and stays data.
	cmd := exec.CommandContext(ctx, t.Binary, args...)
	cmd.Stdin = strings.NewReader(stdin)
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr

	runErr := cmd.Run()
	if runErr != nil && parent.Err() != nil {
		return nil, stopped(parent, true)
	}
	if errors.Is(ctx.Err(), context.DeadlineExceeded) {
		return nil, &UnavailableError{
			Message:                     "the Astrolab engine did not finish within the timeout.",
			RequestMayHaveBeenDelivered: true,
			Err:                         ctx.Err(),
		}
	}

	limit := t.MaxResponseBytes
	if limit <= 0 {
		limit = DefaultMaxResponseBytes
	}
	if stdout.Len() > limit {
		return nil, &ResultTooLargeError{Announced: stdout.Len(), Cap: limit}
	}

	output := bytes.TrimSpace(stdout.Bytes())
	var decoded map[string]any
	if len(output) > 0 {
		if err := decodeJSON(output, &decoded); err != nil {
			return nil, &ProtocolError{Message: "the engine wrote output that is not JSON: " + err.Error()}
		}
	}

	// An engine error is reported by CODE even when the exit status is non-zero, so the code is
	// read before the status is judged.
	if raw, ok := decoded["error"].(map[string]any); ok {
		return nil, engineError(raw)
	}
	if ok, present := decoded["ok"].(bool); present && !ok {
		return nil, &ProtocolError{Message: "the engine reported a failure without an error object."}
	}
	if runErr != nil {
		// The engine writes its failure envelope to stderr, leaving stdout empty.
		if raw, ok := stderrEnvelope(stderr.Bytes()); ok {
			return nil, engineError(raw)
		}
		return nil, &UnavailableError{
			Message:                     "the Astrolab engine exited with a failure status.",
			RequestMayHaveBeenDelivered: true,
			Err:                         runErr,
		}
	}

	// Either the daemon's {ok, result} envelope or a bare {rows, meta}.
	result := decoded
	if inner, ok := decoded["result"].(map[string]any); ok {
		result = inner
	}
	if op == "query" {
		_, hasRows := result["rows"]
		_, hasMeta := result["meta"]
		if !hasRows || !hasMeta {
			return nil, &ProtocolError{Message: "the engine output has no \"rows\" and \"meta\"."}
		}
	}

	return &Response{Result: result, Transport: "cli"}, nil
}

// commandFor returns the argument slice and the stdin for an op. The subcommand names mirror the
// daemon's own op enum.
func (t *CLITransport) commandFor(op string, payload map[string]any) ([]string, string, error) {
	var args []string
	var stdin string

	switch op {
	case "query", "export":
		// A spec carrying `output` is an export; the engine decides from the spec itself.
		body, err := encodeJSON(payload)
		if err != nil {
			return nil, "", &ProtocolError{Message: "cannot encode the spec as JSON: " + err.Error()}
		}
		args, stdin = []string{"query", "--format", "json"}, string(body)
	case "entries":
		body, err := encodeJSON(payload)
		if err != nil {
			return nil, "", &ProtocolError{Message: "cannot encode the question as JSON: " + err.Error()}
		}
		args, stdin = []string{op}, string(body)
	case "ingest":
		lines, err := ndjson(payload)
		if err != nil {
			return nil, "", err
		}
		args, stdin = []string{"ingest"}, lines
	case "compact", "aggregate":
		args = []string{op}
	case "prune":
		flags, err := pruneFlags(payload)
		if err != nil {
			return nil, "", err
		}
		args = append([]string{op}, flags...)
	case "ping", "version":
		args = []string{"version", "--format", "json"}
	default:
		return nil, "", &ProtocolError{Message: "unknown op " + show(op) + "."}
	}

	return t.withConfig(args), stdin, nil
}

// pruneFlags turns a prune payload into the binary's flags. The payload holds an optional dry_run
// and, both or neither, the expected retention. Anything else is refused: a key dropped here could
// turn a dry run into a deletion.
func pruneFlags(payload map[string]any) ([]string, error) {
	refused := &ProtocolError{Message: "a prune payload holds dry_run (true or false) and, both or neither, " +
		keyRetentionRaw + " and " + keyRetentionParquet + " (whole numbers)."}
	var flags []string
	read := 0
	if value, set := payload["dry_run"]; set {
		dry, ok := value.(bool)
		if !ok {
			return nil, refused
		}
		if dry {
			flags = append(flags, "--dry-run")
		}
		read++
	}
	raw, hasRaw := payload[keyRetentionRaw]
	parquet, hasParquet := payload[keyRetentionParquet]
	if hasRaw || hasParquet {
		r, rawOK := whole(raw)
		p, parquetOK := whole(parquet)
		if !rawOK || !parquetOK {
			return nil, refused
		}
		flags = append(flags, "--retention-days-raw", strconv.FormatInt(r, 10),
			"--retention-days-parquet", strconv.FormatInt(p, 10))
		read += 2
	}
	if read != len(payload) {
		return nil, refused
	}
	return flags, nil
}

func (t *CLITransport) withConfig(args []string) []string {
	if t.ConfigPath == "" {
		return args
	}
	if info, err := os.Stat(t.ConfigPath); err != nil || info.IsDir() {
		return args
	}
	// The flag follows the subcommand, which is where the engine's parser expects it.
	out := make([]string, 0, len(args)+2)
	out = append(out, args[0], "--config", t.ConfigPath)
	return append(out, args[1:]...)
}

// ndjson renders an ingest batch: one JSON object per line, one process per FLUSH and never one
// per event.
func ndjson(payload map[string]any) (string, error) {
	raw, ok := payload["events"]
	if !ok {
		return "", &ProtocolError{Message: "an ingest payload needs an \"events\" list."}
	}
	events, ok := raw.([]map[string]any)
	if !ok {
		generic, isSlice := raw.([]any)
		if !isSlice {
			return "", &ProtocolError{Message: "an ingest payload needs an \"events\" list."}
		}
		events = make([]map[string]any, 0, len(generic))
		for _, item := range generic {
			event, isObject := item.(map[string]any)
			if !isObject {
				return "", &ProtocolError{Message: "every ingest event must be an object."}
			}
			events = append(events, event)
		}
	}

	var out bytes.Buffer
	for _, event := range events {
		line, err := encodeJSON(event)
		if err != nil {
			return "", &ProtocolError{Message: "cannot encode an event as JSON: " + err.Error()}
		}
		out.Write(line)
		out.WriteByte('\n')
	}
	if out.Len() > MaxRequestBytes {
		return "", &RequestTooLargeError{Size: out.Len(), Cap: MaxRequestBytes}
	}
	return out.String(), nil
}

// stderrEnvelope returns the error object on the last line of stderr. Anything else there is an
// operator log and is never quoted to the caller.
func stderrEnvelope(stderr []byte) (map[string]any, bool) {
	lines := bytes.Split(bytes.TrimSpace(stderr), []byte("\n"))
	var envelope map[string]any
	if err := decodeJSON(lines[len(lines)-1], &envelope); err != nil {
		return nil, false
	}
	raw, ok := envelope["error"].(map[string]any)
	return raw, ok
}
