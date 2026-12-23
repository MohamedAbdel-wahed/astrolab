package astrolab

import (
	"fmt"
	"log/slog"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"time"

	laravel "go.laravel.com"
)

// Money declares a field whose values are integer minor units: 45075 at scale 2 is 450.75.
type Money struct {
	Currency string
	Scale    int
}

// A Source is one named source of the engine's configuration (docs/configuration.md). The engine
// validates it; this package only writes it down.
type Source struct {
	// Kind is "events", "logs" or "database".
	Kind string

	// Parser is a log source's "nginx_combined_request_time", "laravel" or "jsonl".
	Parser, LogFormat string
	// BaseDir holds a log source's files. A relative one is under the application's root.
	BaseDir, Glob, Timezone, UnmatchedEndpoint string
	// EndpointRules are path templates such as "/users/:id".
	EndpointRules []string
	// FieldMap maps "ts", "level", "channel" and "message" for the jsonl parser.
	FieldMap map[string]string

	// DSNEnv names the environment variable with a database source's read-only credentials.
	DSNEnv string
	// Tables allows a database source's tables and columns.
	Tables map[string][]string

	// Queryable, when not empty, is a strict field allowlist.
	Queryable []string
	// Money declares the money fields.
	Money map[string]Money
	// OnInvalidMoney is "error", "skip_record" or "null".
	OnInvalidMoney string
}

// Settings are what [NewPackage] reads from the environment and then lets the application change.
// A relative path is under the application's root (APP_BASE_PATH).
type Settings struct {
	// Config says how the client reaches the engine: ASTROLAB_MODE (auto, daemon or cli),
	// ASTROLAB_SOCKET, ASTROLAB_BINARY and ASTROLAB_SECURITY_SOURCE. EngineConfig defaults to
	// astrolab.toml under Root. A Transport set here replaces the engine; it is for tests.
	Config

	// Version is the engine version astrolab:doctor expects (ASTROLAB_ENGINE_VERSION).
	Version string
	// SHA256 is the engine binary's checksum (ASTROLAB_BINARY_SHA256).
	SHA256 string
	// Root is where the engine keeps its data (ASTROLAB_STORAGE).
	Root string
	// ExportDir is where exports are written. It defaults to exports under Root.
	ExportDir string
	// DirMode and FileMode are the permissions of the engine's directories and files.
	DirMode, FileMode os.FileMode
	// WriterID names this writer (ASTROLAB_WRITER_ID). Empty keeps the engine's default.
	WriterID string
	// Sources are the engine's sources. The money fields of the event sources are also checked
	// as events are tracked.
	Sources map[string]Source
	// Storage, Limits and Ingest add keys to the engine's tables of the same names, such as
	// Limits["timeout_ms"]. Keys left out keep the engine's defaults.
	Storage, Limits, Ingest map[string]any

	// FlushInterval is how often a server or worker sends buffered events
	// (ASTROLAB_FLUSH_INTERVAL, such as "1s").
	FlushInterval time.Duration
	// Reports are the application's reports. There is no discovery: each is listed here.
	Reports []Report
	// ReportsDir is where astrolab:make-report writes.
	ReportsDir string
	// ScheduleMaintenance schedules astrolab:compact and prune daily (ASTROLAB_SCHEDULE). It is
	// off by default. astrolab:aggregate is not scheduled: the engine still answers it with
	// not_implemented.
	ScheduleMaintenance bool
}

func invalid(key, problem string) error {
	return &ConfigError{Code: CodeConfiguration, Key: key, Message: "astrolab: " + key + " " + problem + "."}
}

// clientMode reads a mode in the client's words or the engine's, which says "daemon".
func clientMode(mode string) (string, bool) {
	switch mode {
	case "", ModeAuto:
		return ModeAuto, true
	case ModeSocket, "daemon":
		return ModeSocket, true
	case ModeCLI:
		return ModeCLI, true
	}
	return "", false
}

// slogLogger writes warnings to the default logger, which laravel.Run sets to the application's.
type slogLogger struct{}

func (slogLogger) Printf(format string, v ...any) { slog.Warn(fmt.Sprintf(format, v...)) }

// loadSettings reads the environment, applies the application's changes, checks what this
// package itself relies on, and makes the paths absolute.
func loadSettings(app *laravel.Registrar, configure []func(*Settings)) (*Settings, error) {
	env := app.Env()
	s := &Settings{
		Config: Config{
			Mode:               env.String("ASTROLAB_MODE", ModeAuto),
			Socket:             env.String("ASTROLAB_SOCKET", "storage/astrolab/astrolab.sock"),
			Binary:             env.String("ASTROLAB_BINARY", "storage/astrolab/bin/astrolab"),
			MaintenanceTimeout: maintenanceTimeout,
			Security: SecurityConfig{
				Source: env.String("ASTROLAB_SECURITY_SOURCE"),
				FailedLogins: FailedLoginsConfig{
					OutcomeField: "outcome", FailedValue: "failed", ActorField: "remote_addr",
				},
			},
		},
		Version:  env.String("ASTROLAB_ENGINE_VERSION", "0.1.0"),
		SHA256:   env.String("ASTROLAB_BINARY_SHA256"),
		Root:     env.String("ASTROLAB_STORAGE", "storage/astrolab"),
		DirMode:  0o750,
		FileMode: 0o640,
		WriterID: env.String("ASTROLAB_WRITER_ID"),
		// The engine's own defaults, less the nginx source: its directory is not the
		// application's.
		Sources: map[string]Source{
			"events": {Kind: "events", Money: map[string]Money{"amount": {Currency: "EGP", Scale: 2}}},
			// The JSON lines of Laravel's daily log channel (LOG_CHANNEL=daily, LOG_FORMAT=json).
			"app_log": {
				Kind: "logs", Parser: "jsonl", BaseDir: "storage/logs", Glob: "laravel-*.log",
				FieldMap: map[string]string{"ts": "time", "level": "level", "channel": "channel", "message": "message"},
			},
		},
		FlushInterval: time.Second,
		ReportsDir:    "reports",
	}

	if _, ok := clientMode(s.Mode); !ok {
		return nil, invalid("ASTROLAB_MODE", "must be auto, daemon or cli")
	}
	if text := env.String("ASTROLAB_FLUSH_INTERVAL"); text != "" {
		interval, err := time.ParseDuration(text)
		if err != nil || interval <= 0 {
			return nil, invalid("ASTROLAB_FLUSH_INTERVAL", "must be a positive duration such as 1s")
		}
		s.FlushInterval = interval
	}
	if text := env.String("ASTROLAB_MAINTENANCE_TIMEOUT"); text != "" {
		timeout, err := time.ParseDuration(text)
		if err != nil || timeout <= 0 {
			return nil, invalid("ASTROLAB_MAINTENANCE_TIMEOUT", "must be a positive duration such as 1h")
		}
		s.MaintenanceTimeout = timeout
	}
	if text := env.String("ASTROLAB_SCHEDULE"); text != "" {
		on, err := strconv.ParseBool(text)
		if err != nil {
			return nil, invalid("ASTROLAB_SCHEDULE", "must be true or false")
		}
		s.ScheduleMaintenance = on
	}

	for _, change := range configure {
		change(s)
	}

	mode, ok := clientMode(s.Mode)
	switch {
	case !ok:
		return nil, invalid("mode", "must be auto, daemon or cli")
	case s.FlushInterval <= 0:
		return nil, invalid("flush_interval", "must be longer than zero")
	case s.MaintenanceTimeout <= 0:
		return nil, invalid("maintenance_timeout", "must be longer than zero")
	case s.Root == "":
		return nil, invalid("root", "is not set")
	}
	if _, err := s.retention(); err != nil {
		return nil, err
	}
	s.Mode = mode
	for _, name := range slices.Sorted(maps.Keys(s.Sources)) {
		for field := range s.Sources[name].Money {
			if !ValidName(name) || !ValidName(field) {
				key := "sources"
				if ValidName(name) {
					key += "." + name + ".money"
				}
				return nil, invalid(key, "has a name that is not a legal field or source name")
			}
		}
	}

	base := app.Config().App.BasePath
	absolute := func(path string) string {
		if path == "" || filepath.IsAbs(path) {
			return path
		}
		return filepath.Join(base, path)
	}
	s.Root, s.Binary, s.Socket = absolute(s.Root), absolute(s.Binary), absolute(s.Socket)
	if s.ExportDir == "" {
		s.ExportDir = filepath.Join(s.Root, "exports")
	}
	if s.EngineConfig == "" {
		s.EngineConfig = filepath.Join(s.Root, "astrolab.toml")
	}
	s.ExportDir, s.EngineConfig = absolute(s.ExportDir), absolute(s.EngineConfig)
	s.ReportsDir = absolute(s.ReportsDir)

	s.Sources = maps.Clone(s.Sources)
	for name, source := range s.Sources {
		source.BaseDir = absolute(source.BaseDir)
		s.Sources[name] = source
	}
	if s.Security.SourceKind == "" {
		s.Security.SourceKind = s.Sources[s.Security.Source].Kind
	}
	// The engine's own timeout plus a second of grace, as in the PHP adapter.
	if ms, ok := count(s.Limits["timeout_ms"]); ok && s.Timeout == 0 {
		s.Timeout = time.Duration(ms)*time.Millisecond + time.Second
	}
	if size, ok := count(s.Limits["max_response_bytes"]); ok && s.MaxResponseBytes == 0 {
		s.MaxResponseBytes = int(size)
	}
	if s.Log == nil {
		s.Log = slogLogger{}
	}
	return s, nil
}

func count(value any) (int64, bool) {
	switch v := value.(type) {
	case int:
		return int64(v), v > 0
	case int64:
		return v, v > 0
	}
	return 0, false
}

// moneyFields are the money fields declared on any event source.
func (s *Settings) moneyFields() []string {
	var fields []string
	for _, source := range s.Sources {
		if source.Kind == "events" {
			fields = slices.AppendSeq(fields, maps.Keys(source.Money))
		}
	}
	slices.Sort(fields)
	return slices.Compact(fields)
}
