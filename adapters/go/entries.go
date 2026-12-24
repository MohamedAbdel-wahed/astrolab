package astrolab

import (
	"context"
	"encoding/json"
	"errors"
	"time"
)

// CodeNewerEngineRequired is the code of the [*EngineError] of an engine that does not know an
// operation this package asks for: it is older than the package.
const CodeNewerEngineRequired = "newer_engine_required"

// The modes of an [EntriesRequest].
const (
	EntriesList   = "list"
	EntriesGroups = "groups"
	EntriesOne    = "entry"
)

// An EntriesRequest is a question about single log entries (docs/log-entries.md). A member left
// at its zero value is not sent. The engine reads, filters, masks and pages, and refuses a filter
// that the source's parser has no field for.
type EntriesRequest struct {
	// Source is a configured log source.
	Source string
	// Mode is EntriesList (the default), EntriesGroups or EntriesOne.
	Mode string
	// ID is an entry's id, in mode EntriesOne only.
	ID string
	// From is included and To is excluded.
	From, To time.Time
	// Levels keeps any of these, whatever their case. Not for nginx.
	Levels []string
	// StatusMin and StatusMax are both included. nginx only.
	StatusMin, StatusMax int
	// Path keeps requests whose path contains it. nginx only.
	Path string
	// MinSeconds keeps requests that took at least this long. nginx only.
	MinSeconds float64
	// Search is part of what an entry shows, ASCII letters in either case.
	Search string
	// Limit is 1 to 200 entries or groups; the engine's default is 50.
	Limit int
	// Cursor is the Next of an earlier answer to the same question, in mode EntriesList.
	Cursor string
}

// LogEntries is the engine's answer. Entries and groups are as it sent them: their numbers are
// json.Number, and a member that the source's Queryable leaves out is absent.
type LogEntries struct {
	Source, Parser string
	// Entries are newest first; Groups the most recent first.
	Entries, Groups []map[string]any
	// Next goes on from here, and is empty when there is nothing older.
	Next string
	// Complete is false when the engine stopped after its share of bytes, not at the end.
	Complete bool
	// Reached is the oldest time looked at, as RFC 3339, or empty.
	Reached string
	// UnreadableLines belong to no entry.
	UnreadableLines int64
}

func (r EntriesRequest) payload() (map[string]any, error) {
	if err := checkName(r.Source, "log source"); err != nil {
		return nil, err
	}
	payload := map[string]any{"source": r.Source}
	set := func(key, value string) {
		if value != "" {
			payload[key] = value
		}
	}
	number := func(key string, value int) {
		if value != 0 {
			payload[key] = value
		}
	}
	set("mode", r.Mode)
	set("id", r.ID)
	set("path", r.Path)
	set("search", r.Search)
	set("cursor", r.Cursor)
	number("status_min", r.StatusMin)
	number("status_max", r.StatusMax)
	number("limit", r.Limit)
	if r.MinSeconds != 0 {
		payload["min_seconds"] = r.MinSeconds
	}
	if len(r.Levels) > 0 {
		payload["levels"] = r.Levels
	}
	if !r.From.IsZero() {
		payload["from"] = r.From.Format(time.RFC3339)
	}
	if !r.To.IsZero() {
		payload["to"] = r.To.Format(time.RFC3339)
	}
	return payload, nil
}

// Entries reads single entries of a log source. An engine older than this operation gives an
// [*EngineError] with CodeNewerEngineRequired.
func (c *Client) Entries(ctx context.Context, request EntriesRequest) (*LogEntries, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	payload, err := request.payload()
	if err != nil {
		return nil, err
	}
	response, err := sendContext(ctx, c.transport, "entries", payload)
	if err != nil {
		var engine *EngineError
		// An older daemon does not know the op; an older binary does not know the subcommand.
		if errors.As(err, &engine) && (engine.Code == "unknown_op" || engine.Code == CodeUsageError) {
			return nil, &EngineError{
				Code: CodeNewerEngineRequired, Details: map[string]any{},
				Message: "reading log entries needs a newer engine. Update the engine binary, and restart astrolab:daemon if it runs.",
			}
		}
		return nil, err
	}
	return decodeEntries(response.Result)
}

func decodeEntries(result map[string]any) (*LogEntries, error) {
	source, hasSource := result["source"].(string)
	complete, hasComplete := result["complete"].(bool)
	if !hasSource || !hasComplete {
		return nil, &ProtocolError{Message: "the engine output is not a list of log entries."}
	}
	objects := func(key string) []map[string]any {
		var out []map[string]any
		list, _ := result[key].([]any)
		for _, item := range list {
			if object, ok := item.(map[string]any); ok {
				out = append(out, object)
			}
		}
		return out
	}
	answer := &LogEntries{
		Source: source, Parser: text(result["parser"]), Entries: objects("entries"), Groups: objects("groups"),
		Next: text(result["next"]), Complete: complete, Reached: text(result["reached"]),
	}
	if n, ok := result["unreadable_lines"].(json.Number); ok {
		answer.UnreadableLines, _ = n.Int64()
	}
	return answer, nil
}
