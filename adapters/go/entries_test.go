package astrolab_test

import (
	"encoding/json"
	"errors"
	"reflect"
	"slices"
	"testing"
	"time"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// scripted answers every operation the same way and keeps what was sent.
type scripted struct {
	result   map[string]any
	err      error
	ops      []string
	payloads []string
}

func (s *scripted) Send(op string, payload map[string]any) (*astrolab.Response, error) {
	body, _ := json.Marshal(payload)
	s.ops, s.payloads = append(s.ops, op), append(s.payloads, string(body))
	if s.err != nil {
		return nil, s.err
	}
	return &astrolab.Response{Result: s.result, Transport: "fake"}, nil
}

func logResult() map[string]any {
	return map[string]any{
		"source": "app_log", "parser": "laravel",
		"entries": []any{map[string]any{"id": "81-4096", "message": "Payment failed"}}, "groups": []any{},
		"next": "abc", "complete": false, "reached": "2026-12-17T12:00:00Z", "unreadable_lines": json.Number("2"),
	}
}

func TestEntriesAsksWithExactlyWhatWasChosen(t *testing.T) {
	sent := &scripted{result: logResult()}
	client := newClient(t, sent)
	cairo := time.FixedZone("", 2*3600)

	answer, err := client.Entries(t.Context(), astrolab.EntriesRequest{
		Source: "app_log", Levels: []string{"error"}, Search: "x", Limit: 10, Cursor: "c1",
		From: time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC), To: time.Date(2026, 12, 2, 3, 0, 0, 0, cairo),
	})
	if err != nil {
		t.Fatal(err)
	}
	if answer.Entries[0]["message"] != "Payment failed" || answer.Next != "abc" || answer.Complete ||
		answer.Reached != "2026-12-17T12:00:00Z" || answer.UnreadableLines != 2 {
		t.Errorf("answer %+v", answer)
	}
	for _, request := range []astrolab.EntriesRequest{
		{Source: "nginx", Mode: astrolab.EntriesGroups, StatusMin: 500, StatusMax: 599, Path: "/api", MinSeconds: 1.5},
		{Source: "app_log", Mode: astrolab.EntriesOne, ID: "81-4096"},
	} {
		if _, err := client.Entries(t.Context(), request); err != nil {
			t.Fatal(err)
		}
	}
	want := []string{
		`{"cursor":"c1","from":"2026-12-01T00:00:00Z","levels":["error"],"limit":10,"search":"x","source":"app_log","to":"2026-12-02T03:00:00+02:00"}`,
		`{"min_seconds":1.5,"mode":"groups","path":"/api","source":"nginx","status_max":599,"status_min":500}`,
		`{"id":"81-4096","mode":"entry","source":"app_log"}`,
	}
	if !reflect.DeepEqual(sent.payloads, want) || !slices.Equal(sent.ops, []string{"entries", "entries", "entries"}) {
		t.Errorf("sent %v %v", sent.ops, sent.payloads)
	}
}

func TestEntriesRefusesWhatIsNotAnAnswer(t *testing.T) {
	sent := &scripted{result: map[string]any{"rows": []any{}}}
	client := newClient(t, sent)
	var protocol *astrolab.ProtocolError
	if _, err := client.Entries(t.Context(), astrolab.EntriesRequest{Source: "app_log"}); !errors.As(err, &protocol) {
		t.Errorf("error %v", err)
	}
	if _, err := client.Entries(t.Context(), astrolab.EntriesRequest{Source: "no such"}); err == nil || len(sent.ops) != 1 {
		t.Errorf("a bad source name was sent: %v %v", err, sent.ops)
	}
}

func TestAnOlderEngineIsNamedAsSuch(t *testing.T) {
	for code, want := range map[string]string{
		"unknown_op": astrolab.CodeNewerEngineRequired, astrolab.CodeUsageError: astrolab.CodeNewerEngineRequired,
		astrolab.CodeSpecInvalid: astrolab.CodeSpecInvalid,
	} {
		client := newClient(t, &scripted{err: &astrolab.EngineError{Code: code, Message: "no"}})
		_, err := client.Entries(t.Context(), astrolab.EntriesRequest{Source: "app_log"})
		var engine *astrolab.EngineError
		if !errors.As(err, &engine) || engine.Code != want {
			t.Errorf("%s gave %v", code, err)
		}
	}
}

func TestEntriesGoToTheCommandLineOnStdin(t *testing.T) {
	binary, logPath := fakeBinary(t)
	t.Setenv("ASTROLAB_FAKE_ENGINE_OUTPUT", `{"source":"app_log","complete":true,"entries":[]}`)
	client := newClient(t, astrolab.NewCLITransport(binary))
	if _, err := client.Entries(t.Context(), astrolab.EntriesRequest{Source: "app_log", Search: "secret words"}); err != nil {
		t.Fatal(err)
	}
	calls := readCalls(t, logPath)
	if len(calls) != 1 || !slices.Equal(calls[0].Argv, []string{"entries"}) || calls[0].Stdin != `{"search":"secret words","source":"app_log"}` {
		t.Errorf("run %+v", calls)
	}
}

func TestEntriesMayBeRepeated(t *testing.T) {
	if !slices.Contains(astrolab.Ops, "entries") || !slices.Contains(astrolab.IdempotentOps, "entries") {
		t.Fatal("entries is not a repeatable op")
	}
}

func newClient(t *testing.T, transport astrolab.Transport) *astrolab.Client {
	t.Helper()
	client, err := astrolab.NewClient(astrolab.Config{Transport: transport})
	if err != nil {
		t.Fatal(err)
	}
	return client
}
