package astrolab_test

import (
	"context"
	"encoding/json"
	"errors"
	"math"
	"strings"
	"testing"
	"time"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// trackOne tracks one event and returns it as the transport received it.
func trackOne(t *testing.T, name string, props astrolab.Props, money ...string) map[string]any {
	t.Helper()
	transport := &recorder{}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, MoneyFields: money})
	if err := tracker.Track(context.Background(), name, props); err != nil {
		t.Fatalf("Track: %v", err)
	}
	if err := tracker.Flush(context.Background()); err != nil {
		t.Fatalf("Flush: %v", err)
	}
	events := transport.events()
	if len(events) != 1 {
		t.Fatalf("events = %d, want 1", len(events))
	}
	return events[0]
}

func asJSON(t *testing.T, v any) string {
	t.Helper()
	out, err := json.Marshal(v)
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	return string(out)
}

func TestTrackNormalizesToTheIncomingEventShape(t *testing.T) {
	type userID int64
	cairo := time.FixedZone("", 2*3600)
	event := trackOne(t, "order.paid", astrolab.Props{
		"user_id":    userID(7),
		"session_id": "s1",
		"anon_id":    nil,
		"ts":         time.Date(2026, 12, 4, 9, 30, 17, 123456999, cairo),
		"email":      "a@example.com", // untouched: redaction is the core's job
		"paid_at":    time.Date(2026, 12, 4, 9, 30, 0, 0, time.UTC),
		"big":        int64(9007199254740993),
	})
	want := `{"anon_id":null,"event":"order.paid","properties":{"big":9007199254740993,"email":"a@example.com",` +
		`"paid_at":"2026-12-04T09:30:00Z"},"session_id":"s1","ts":"2026-12-04T09:30:17.123456+02:00","user_id":"7"}`
	if got := asJSON(t, event); got != want {
		t.Errorf("event\n got %s\nwant %s", got, want)
	}
}

func TestTrackStampsTheCurrentInstantAndKeepsPropertiesAnObject(t *testing.T) {
	before := time.Now().Truncate(time.Microsecond)
	event := trackOne(t, "ping", nil)
	ts, _ := event["ts"].(string)
	at, err := time.Parse("2006-01-02T15:04:05.000000Z", ts)
	if err != nil || at.Before(before) || at.After(time.Now()) {
		t.Errorf("ts = %q (%v), want now in UTC with six fraction digits", ts, err)
	}
	if got := asJSON(t, event["properties"]); got != `{}` {
		t.Errorf("properties = %s, want {}", got)
	}
}

func TestTrackKeepsAValidTimestampStringVerbatim(t *testing.T) {
	const ts = "2026-12-04T09:30:17.123456789-05:00"
	if got := trackOne(t, "a", astrolab.Props{"ts": ts})["ts"]; got != ts {
		t.Errorf("ts = %v", got)
	}
}

func TestTrackRefusesBadInputWithATypedError(t *testing.T) {
	const secret = "SENTINEL-4111"
	cases := map[string]struct {
		name  string
		props astrolab.Props
	}{
		"bad event name":    {"bad name", nil},
		"empty event name":  {"", nil},
		"reserved event":    {"x", astrolab.Props{"event": secret}},
		"reserved seq":      {"x", astrolab.Props{"ingest_seq": 1}},
		"reserved writer":   {"x", astrolab.Props{"writer_id": secret}},
		"ts without offset": {"x", astrolab.Props{"ts": "2026-12-04T09:30:17"}},
		"ts not a date":     {"x", astrolab.Props{"ts": "2026-13-04T09:30:17Z"}},
		"ts wrong type":     {"x", astrolab.Props{"ts": 1700000000}},
		"float identity":    {"x", astrolab.Props{"user_id": 1.5}},
		"NaN property":      {"x", astrolab.Props{"n": math.NaN()}},
		"channel property":  {"x", astrolab.Props{"c": make(chan int)}},
	}
	for label, c := range cases {
		t.Run(label, func(t *testing.T) {
			transport := &recorder{}
			tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport})
			err := tracker.Track(context.Background(), c.name, c.props)
			var spec *astrolab.SpecError
			if !errors.As(err, &spec) || spec.Code != astrolab.CodeSpecInvalid {
				t.Fatalf("err = %#v, want *SpecError with spec_invalid", err)
			}
			if strings.Contains(err.Error(), secret) {
				t.Error("the error message carries a property value")
			}
			if err := tracker.Flush(context.Background()); err != nil || len(transport.events()) != 0 {
				t.Errorf("a refused event was buffered (%v)", err)
			}
		})
	}
}

type piasters int64

// A money type that renders itself as major units must not be able to change what is stored.
func (p piasters) MarshalJSON() ([]byte, error) { return []byte(`"450.75"`), nil }

func TestTrackRefusesNonIntegerMoney(t *testing.T) {
	five := 5
	for label, value := range map[string]any{
		"float": 450.75, "whole float": 450.0, "string": "450", "bool": true, "slice": []int{4},
		"json.Number": json.Number("450"), "pointer": &five, "uint64 overflow": uint64(math.MaxInt64) + 1,
	} {
		t.Run(label, func(t *testing.T) {
			tracker := newTracker(t, astrolab.TrackerOptions{Transport: &recorder{}, MoneyFields: []string{"amount"}})
			err := tracker.Track(context.Background(), "order_paid", astrolab.Props{"amount": value})
			var spec *astrolab.SpecError
			if !errors.As(err, &spec) || spec.Code != astrolab.CodeMoneyMustBeMinorUnits {
				t.Fatalf("err = %#v, want money_must_be_minor_units", err)
			}
			if !strings.Contains(err.Error(), `"amount"`) {
				t.Errorf("message does not name the field: %s", err)
			}
		})
	}
}

func TestTrackAcceptsIntegerMoney(t *testing.T) {
	for label, value := range map[string]any{
		"int": 45075, "int32": int32(45075), "uint64": uint64(45075), "named with MarshalJSON": piasters(45075),
	} {
		t.Run(label, func(t *testing.T) {
			event := trackOne(t, "order_paid", astrolab.Props{"amount": value, "ratio": 0.15}, "amount")
			if got := asJSON(t, event["properties"]); got != `{"amount":45075,"ratio":0.15}` {
				t.Errorf("properties = %s", got)
			}
		})
	}
	event := trackOne(t, "order_paid", astrolab.Props{"amount": nil}, "amount")
	if got := asJSON(t, event["properties"]); got != `{"amount":null}` {
		t.Errorf("properties = %s", got)
	}
}

func TestMutatingPropsAfterTrackHasNoEffect(t *testing.T) {
	transport := &recorder{}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport})
	nested := map[string]any{"city": "Cairo"}
	list := []string{"a"}
	props := astrolab.Props{"nested": nested, "list": list, "n": 1}
	if err := tracker.Track(context.Background(), "a", props); err != nil {
		t.Fatalf("Track: %v", err)
	}
	nested["city"], list[0], props["n"] = "Giza", "z", 2
	props["added"] = true
	if err := tracker.Flush(context.Background()); err != nil {
		t.Fatalf("Flush: %v", err)
	}
	want := `{"list":["a"],"n":1,"nested":{"city":"Cairo"}}`
	if got := asJSON(t, transport.events()[0]["properties"]); got != want {
		t.Errorf("properties = %s, want %s", got, want)
	}
}
