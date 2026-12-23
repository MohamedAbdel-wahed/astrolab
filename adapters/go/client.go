package astrolab

import (
	"context"
	"sync"
	"time"
)

// The values of [Config.Mode]: `engine.mode` in the other adapters.
const (
	// ModeAuto tries the daemon socket and falls back to the engine binary. It is the default.
	ModeAuto = "auto"
	// ModeSocket talks to the daemon only.
	ModeSocket = "socket"
	// ModeCLI runs the engine binary only.
	ModeCLI = "cli"
)

// CodeConfiguration is the code of a [*ConfigError] raised by [NewClient].
const CodeConfiguration = "configuration_error"

// Config says how a [Client] reaches the engine.
type Config struct {
	// Mode is ModeAuto, ModeSocket or ModeCLI. Empty means ModeAuto.
	Mode string
	// Socket is the daemon's socket path. Required by the socket and auto modes.
	Socket string
	// Binary is the engine binary's path. Required by the cli and auto modes.
	Binary string
	// EngineConfig is the engine's configuration file, passed to the binary. It is optional.
	EngineConfig string
	// Timeout bounds the daemon's answer and, separately, the child process, so a fallback in
	// auto mode can take up to twice as long. Zero keeps the transports' defaults.
	Timeout time.Duration
	// MaintenanceTimeout bounds compact, aggregate and prune in place of Timeout: a first
	// compaction may rightly take minutes. Zero keeps the transports' default, one hour.
	MaintenanceTimeout time.Duration
	// ConnectTimeout bounds only the connect to the daemon socket. Zero keeps the default.
	ConnectTimeout time.Duration
	// MaxResponseBytes caps what is read back from the engine. Zero keeps the default.
	MaxResponseBytes int
	// Log, when set, records every fallback from the daemon to the binary.
	Log Logger
	// Transport, when set, is used as it is and every field above is ignored. It is for tests.
	Transport Transport
	// Security configures the [Client.Security] presets.
	Security SecurityConfig
}

// A ConfigError is a setting that is missing or unusable. It names the setting and never quotes
// its value, so it cannot leak a path or a credential.
type ConfigError struct {
	// Code is CodeConfiguration or CodeSecurityNotConfigured.
	Code string
	// Key is the setting at fault, such as "socket" or "security.source".
	Key string
	// Message says what to set.
	Message string
}

func (e *ConfigError) Error() string { return e.Message }

// A Client runs queries against one engine. It is safe for concurrent use if its transport is.
type Client struct {
	transport Transport
	security  SecurityConfig

	mu      sync.RWMutex
	reports map[string]Report
}

// NewClient composes the transports the configuration asks for. It does not contact the engine.
func NewClient(config Config) (*Client, error) {
	transport := config.Transport
	if transport == nil {
		var err error
		if transport, err = newTransport(config); err != nil {
			return nil, err
		}
	}
	return &Client{transport: transport, security: config.Security, reports: map[string]Report{}}, nil
}

func newTransport(config Config) (Transport, error) {
	mode := config.Mode
	if mode == "" {
		mode = ModeAuto
	}
	if mode != ModeAuto && mode != ModeSocket && mode != ModeCLI {
		return nil, &ConfigError{Code: CodeConfiguration, Key: "mode", Message: "mode must be auto, socket or cli."}
	}
	if mode != ModeCLI && config.Socket == "" {
		return nil, &ConfigError{Code: CodeConfiguration, Key: "socket", Message: "the " + mode + " mode needs Config.Socket."}
	}
	if mode != ModeSocket && config.Binary == "" {
		return nil, &ConfigError{Code: CodeConfiguration, Key: "binary", Message: "the " + mode + " mode needs Config.Binary."}
	}

	socket := NewSocketTransport(config.Socket)
	cli := NewCLITransport(config.Binary)
	cli.ConfigPath = config.EngineConfig
	if config.Timeout > 0 {
		socket.ReadTimeout, cli.Timeout = config.Timeout, config.Timeout
	}
	if config.MaintenanceTimeout > 0 {
		socket.MaintenanceTimeout, cli.MaintenanceTimeout = config.MaintenanceTimeout, config.MaintenanceTimeout
	}
	if config.ConnectTimeout > 0 {
		socket.ConnectTimeout = config.ConnectTimeout
	}
	if config.MaxResponseBytes > 0 {
		socket.MaxResponseBytes, cli.MaxResponseBytes = config.MaxResponseBytes, config.MaxResponseBytes
	}

	switch mode {
	case ModeSocket:
		return socket, nil
	case ModeCLI:
		return cli, nil
	}
	return &AutoTransport{Socket: socket, CLI: cli, Log: config.Log}, nil
}

// Transport returns the transport the client sends through, so a [Tracker] can share it.
func (c *Client) Transport() Transport { return c.transport }

// Get runs the query and decodes its rows by their declared types.
//
// ctx is checked once, before anything is sent. [Transport.Send] takes no context, so cancelling
// or reaching a deadline after that neither returns early nor stops the engine: Get waits for the
// transport, which [Config.Timeout] bounds, and returns what it answered.
//
// A query with an output section is refused; use [Client.Export].
func (c *Client) Get(ctx context.Context, q Query) (*Result, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	spec, err := q.Spec()
	if err != nil {
		return nil, err
	}
	if spec["output"] != nil {
		return nil, specErrorf("this query writes a file: call Export, not Get.")
	}
	response, err := c.transport.Send("query", spec)
	if err != nil {
		return nil, err
	}
	return DecodeResult(response)
}

// ExportResult is the outcome of [Client.Export]. The ENGINE wrote the file into its configured
// export directory; this package never sees its path or contents.
type ExportResult struct {
	// Filename is the single path component the spec asked for.
	Filename string
	// Format is csv, parquet or ndjson.
	Format string
	// Meta is nil when the engine reported none.
	Meta *Meta
	// Details is the engine's whole answer, verbatim. Its numbers are json.Number.
	Details map[string]any
	// Transport is how the answer arrived: "socket" or "cli".
	Transport string
	// FallbackReason is set when the daemon was abandoned for the CLI.
	FallbackReason string
}

// Export runs the query and has the engine write the result to filename in its export directory,
// in the format the extension names. It replaces any output already on the query; pass an empty
// filename to keep that one instead, which is how to ask for compression or overwrite through
// [Query.Export].
//
// ctx is honoured as in [Client.Get]: an export cancelled after it was sent still runs, and may
// still write the file.
func (c *Client) Export(ctx context.Context, q Query, filename string) (*ExportResult, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if filename != "" {
		q = q.ExportAs(filename)
	}
	spec, err := q.Spec()
	if err != nil {
		return nil, err
	}
	output, ok := spec["output"].(map[string]any)
	if !ok {
		return nil, specErrorf("an export needs a filename.")
	}
	response, err := c.transport.Send("export", spec)
	if err != nil {
		return nil, err
	}

	result := &ExportResult{
		Details:        response.Result,
		Transport:      response.Transport,
		FallbackReason: response.FallbackReason,
	}
	// Both were written by the builder as strings.
	result.Filename, _ = output["filename"].(string)
	result.Format, _ = output["format"].(string)

	if raw := response.Result["meta"]; raw != nil {
		object, isObject := raw.(map[string]any)
		if !isObject {
			return nil, decodeErrorf("result meta must be an object.")
		}
		meta, err := decodeMeta(object)
		if err != nil {
			return nil, err
		}
		meta.Transport = response.Transport
		if response.FallbackReason != "" {
			meta.FallbackReason = response.FallbackReason
			meta.Warnings = append(meta.Warnings, "transport_fallback: "+response.FallbackReason)
		}
		result.Meta = &meta
	}
	return result, nil
}
