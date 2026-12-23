package astrolab_test

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"testing"
	"time"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// recorder is a Transport that keeps every ingest batch. before, when set, runs outside the lock
// with the 1-based call number; its error is the Send's error.
type recorder struct {
	mu      sync.Mutex
	batches [][]map[string]any
	before  func(call int) error
}

func (r *recorder) Send(op string, payload map[string]any) (*astrolab.Response, error) {
	events, ok := payload["events"].([]map[string]any)
	if op != "ingest" || !ok {
		return nil, fmt.Errorf("unexpected send: op %s", op)
	}
	r.mu.Lock()
	r.batches = append(r.batches, events)
	call := len(r.batches)
	r.mu.Unlock()
	if r.before != nil {
		if err := r.before(call); err != nil {
			return nil, err
		}
	}
	return &astrolab.Response{Result: map[string]any{}, Transport: "socket"}, nil
}

func (r *recorder) calls() int {
	r.mu.Lock()
	defer r.mu.Unlock()
	return len(r.batches)
}

func (r *recorder) events() []map[string]any {
	r.mu.Lock()
	defer r.mu.Unlock()
	var all []map[string]any
	for _, batch := range r.batches {
		all = append(all, batch...)
	}
	return all
}

type syncLogger struct {
	mu    sync.Mutex
	lines []string
}

func (l *syncLogger) Printf(format string, v ...any) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.lines = append(l.lines, fmt.Sprintf(format, v...))
}

func (l *syncLogger) all() []string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return append([]string(nil), l.lines...)
}

// newTracker builds a Tracker with no background goroutine unless FlushInterval is set.
func newTracker(t *testing.T, options astrolab.TrackerOptions) *astrolab.Tracker {
	t.Helper()
	if options.FlushInterval == 0 {
		options.FlushInterval = -1
	}
	tracker, err := astrolab.NewTracker(options)
	if err != nil {
		t.Fatalf("NewTracker: %v", err)
	}
	return tracker
}

// trackN tracks events numbered from..from+n-1, each padded to pad bytes.
func trackN(t *testing.T, tracker *astrolab.Tracker, from, n, pad int) {
	t.Helper()
	filler := strings.Repeat("p", pad)
	for i := from; i < from+n; i++ {
		if err := tracker.Track(context.Background(), "bulk", astrolab.Props{"i": i, "pad": filler}); err != nil {
			t.Fatalf("Track: %v", err)
		}
	}
}

// numbers asserts the events are numbered 0..n-1, in order.
func numbers(t *testing.T, events []map[string]any, n int) {
	t.Helper()
	if len(events) != n {
		t.Fatalf("events = %d, want %d", len(events), n)
	}
	for i, event := range events {
		props, _ := event["properties"].(map[string]any)
		if got := fmt.Sprint(props["i"]); got != fmt.Sprint(i) {
			t.Fatalf("event %d is number %s: lost, duplicated or reordered", i, got)
		}
	}
}

func receive[T any](t *testing.T, ch <-chan T, what string) T {
	t.Helper()
	select {
	case v := <-ch:
		return v
	case <-time.After(5 * time.Second):
		t.Fatalf("timed out waiting for %s", what)
		panic("unreachable")
	}
}

// gate blocks the first Send until release is closed.
func gate() (before func(int) error, entered chan int, release chan struct{}) {
	entered, release = make(chan int, 16), make(chan struct{})
	return func(call int) error {
		entered <- call
		if call == 1 {
			<-release
		}
		return nil
	}, entered, release
}

var background = context.Background()

func TestNewTrackerNeedsATransport(t *testing.T) {
	if _, err := astrolab.NewTracker(astrolab.TrackerOptions{}); err == nil {
		t.Fatal("a nil Transport was accepted")
	}
}

func TestConcurrentTrackKeepsExactCounts(t *testing.T) {
	transport := &recorder{}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, FlushInterval: time.Millisecond})
	var wg sync.WaitGroup
	for g := 0; g < 50; g++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for i := 0; i < 40; i++ {
				if err := tracker.Track(background, "hit", astrolab.Props{"id": fmt.Sprintf("%d-%d", g, i)}); err != nil {
					t.Error(err)
				}
				if i%10 == 0 {
					if err := tracker.Flush(background); err != nil {
						t.Error(err)
					}
				}
			}
		}()
	}
	wg.Wait()
	if err := tracker.Close(background); err != nil {
		t.Fatalf("Close: %v", err)
	}
	seen := map[any]bool{}
	for _, event := range transport.events() {
		seen[event["properties"].(map[string]any)["id"]] = true
	}
	if len(transport.events()) != 2000 || len(seen) != 2000 {
		t.Errorf("sent %d, distinct %d, want 2000 of each", len(transport.events()), len(seen))
	}
}

func TestCloseFlushesTheRemainderAndIsIdempotent(t *testing.T) {
	transport := &recorder{}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, FlushInterval: time.Hour})
	trackN(t, tracker, 0, 3, 0)
	for i := 0; i < 2; i++ {
		if err := tracker.Close(background); err != nil {
			t.Fatalf("Close: %v", err)
		}
	}
	numbers(t, transport.events(), 3)
	if transport.calls() != 1 {
		t.Errorf("calls = %d, want 1", transport.calls())
	}

	err := tracker.Track(background, "late", nil)
	var closed *astrolab.TrackerClosedError
	if !errors.As(err, &closed) {
		t.Fatalf("Track after Close = %#v, want *TrackerClosedError", err)
	}
}

func TestFlushSplitsIntoFramesUnderTheCap(t *testing.T) {
	transport := &recorder{}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport})
	trackN(t, tracker, 0, 1000, 1000)
	if err := tracker.Flush(background); err != nil {
		t.Fatalf("Flush: %v", err)
	}
	if transport.calls() < 4 {
		t.Errorf("calls = %d, want several chunks", transport.calls())
	}
	for _, batch := range transport.batches {
		body, err := astrolab.EncodeRequest("ingest", map[string]any{"events": batch}, "0123456789abcdef01234567")
		if err != nil || len(body) > astrolab.MaxRequestBytes {
			t.Fatalf("frame does not fit: %d bytes, %v", len(body), err)
		}
	}
	numbers(t, transport.events(), 1000)
}

func TestOneOversizedEventIsDroppedAndTheRestSent(t *testing.T) {
	transport, logger := &recorder{}, &syncLogger{}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, Log: logger})
	trackN(t, tracker, 0, 1, 0)
	if err := tracker.Track(background, "huge", astrolab.Props{"blob": strings.Repeat("SENTINEL", 40_000)}); err != nil {
		t.Fatalf("Track: %v", err)
	}
	trackN(t, tracker, 1, 1, 0)
	if err := tracker.Flush(background); err != nil {
		t.Fatalf("Flush: %v", err)
	}
	numbers(t, transport.events(), 2)
	lines := logger.all()
	if len(lines) != 1 || !strings.Contains(lines[0], "256 KiB") || !strings.Contains(lines[0], "events=1") ||
		strings.Contains(lines[0], "SENTINEL") {
		t.Errorf("log = %q", lines)
	}
}

func TestNoTransportDropsTheWholeBatchWithOneWarning(t *testing.T) {
	const secret = "SENTINEL@example.com"
	transport, logger := &recorder{}, &syncLogger{}
	transport.before = func(int) error { return &astrolab.UnavailableError{Message: "no transport"} }
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, Log: logger})
	for i := 0; i < 600; i++ { // more than one chunk
		if err := tracker.Track(background, "signup", astrolab.Props{"email": secret, "pad": strings.Repeat("p", 1000)}); err != nil {
			t.Fatalf("Track: %v", err)
		}
	}

	err := tracker.Flush(background)
	var unavailable *astrolab.UnavailableError
	if !errors.As(err, &unavailable) {
		t.Fatalf("Flush = %#v, want *UnavailableError", err)
	}
	lines := logger.all()
	if len(lines) != 1 || !strings.Contains(lines[0], "events=600") || !strings.Contains(lines[0], "engine_unavailable") {
		t.Errorf("log = %q, want one warning with the count and the code", lines)
	}
	if strings.Contains(strings.Join(lines, " ")+err.Error(), secret) {
		t.Error("event contents leaked")
	}
	if err := tracker.Close(background); err != nil || transport.calls() != 1 {
		t.Errorf("calls = %d (%v): the dropped batch was retried", transport.calls(), err)
	}
}

func TestAChunkThatMayHaveLandedIsNeverResent(t *testing.T) {
	transport := &recorder{}
	transport.before = func(int) error {
		return &astrolab.UnavailableError{Message: "timeout", RequestMayHaveBeenDelivered: true}
	}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport})
	trackN(t, tracker, 0, 3, 0)
	if err := tracker.Flush(background); err == nil {
		t.Fatal("the failure was not returned")
	}
	if err := tracker.Close(background); err != nil || transport.calls() != 1 {
		t.Errorf("calls = %d (%v), want 1", transport.calls(), err)
	}
}

func TestARefusedChunkDoesNotStopTheOthers(t *testing.T) {
	transport, logger := &recorder{}, &syncLogger{}
	transport.before = func(call int) error {
		if call == 1 {
			return &astrolab.EngineError{Code: astrolab.CodeTooBusy, Message: "SENTINEL"}
		}
		return nil
	}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, Log: logger})
	trackN(t, tracker, 0, 600, 1000)
	err := tracker.Flush(background)
	if !errors.Is(err, &astrolab.EngineError{Code: astrolab.CodeTooBusy}) {
		t.Fatalf("Flush = %v", err)
	}
	numbers(t, transport.events(), 600)
	lines := logger.all()
	if len(lines) != 1 || !strings.Contains(lines[0], astrolab.CodeTooBusy) || strings.Contains(lines[0], "SENTINEL") {
		t.Errorf("log = %q", lines)
	}
}

func TestAPanickingTransportIsReturnedAsAnError(t *testing.T) {
	transport, logger := &recorder{}, &syncLogger{}
	transport.before = func(int) error { panic("SENTINEL") }
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, Log: logger})
	trackN(t, tracker, 0, 1, 0)
	err := tracker.Flush(background)
	if err == nil || strings.Contains(err.Error()+strings.Join(logger.all(), " "), "SENTINEL") {
		t.Fatalf("err = %v", err)
	}
}

func TestTrackDoesNotWaitForAFlushAndFlushesAreSerialized(t *testing.T) {
	transport := &recorder{}
	before, entered, release := gate()
	transport.before = before
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport})
	trackN(t, tracker, 0, 1, 0)

	first := make(chan error, 1)
	go func() { first <- tracker.Flush(background) }()
	receive(t, entered, "the first send")

	tracked := make(chan struct{})
	go func() {
		trackN(t, tracker, 1, 1, 0)
		close(tracked)
	}()
	receive(t, tracked, "Track during a flush")

	ctx := &waitSignal{Context: background, waiting: make(chan struct{})}
	second := make(chan error, 1)
	go func() { second <- tracker.Flush(ctx) }()
	select {
	case <-ctx.waiting:
	case <-entered:
		t.Fatal("a second flush sent while the first was in progress")
	case <-time.After(5 * time.Second):
		t.Fatal("the second flush never waited")
	}

	// A caller that gives up while waiting for its turn gets its context's error.
	cancelled, cancel := context.WithCancel(background)
	cancel()
	if err := tracker.Flush(cancelled); !errors.Is(err, context.Canceled) {
		t.Errorf("Flush = %v, want context.Canceled", err)
	}

	close(release)
	for _, done := range []chan error{first, second} {
		if err := receive(t, done, "a flush"); err != nil {
			t.Errorf("Flush: %v", err)
		}
	}
	numbers(t, transport.events(), 2)
}

// waitSignal reports when something starts waiting on the context.
type waitSignal struct {
	context.Context
	once    sync.Once
	waiting chan struct{}
}

func (w *waitSignal) Done() <-chan struct{} {
	w.once.Do(func() { close(w.waiting) })
	return nil
}

func TestCancellingBetweenChunksKeepsTheUnsentOnes(t *testing.T) {
	ctx, cancel := context.WithCancel(background)
	transport, logger := &recorder{}, &syncLogger{}
	transport.before = func(int) error { cancel(); return nil }
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, Log: logger})
	trackN(t, tracker, 0, 600, 1000)

	if err := tracker.Flush(ctx); !errors.Is(err, context.Canceled) {
		t.Fatalf("Flush = %v, want context.Canceled", err)
	}
	if transport.calls() != 1 {
		t.Fatalf("calls = %d, want 1", transport.calls())
	}
	trackN(t, tracker, 600, 1, 0) // newer events go behind the returned ones
	if err := tracker.Flush(background); err != nil {
		t.Fatalf("Flush: %v", err)
	}
	numbers(t, transport.events(), 601)
	if lines := logger.all(); len(lines) != 0 {
		t.Errorf("log = %q, want nothing dropped", lines)
	}
}

func TestReturnedChunksRespectTheCap(t *testing.T) {
	ctx, cancel := context.WithCancel(background)
	transport, logger := &recorder{}, &syncLogger{}
	var tracker *astrolab.Tracker
	transport.before = func(call int) error {
		if call == 1 { // fill the buffer while the flush is in progress, then give up
			trackN(t, tracker, 1000, astrolab.MaxBufferedEvents, 0)
			cancel()
		}
		return nil
	}
	tracker = newTracker(t, astrolab.TrackerOptions{Transport: transport, Log: logger})
	trackN(t, tracker, 0, 1000, 1000)

	if err := tracker.Flush(ctx); !errors.Is(err, context.Canceled) {
		t.Fatalf("Flush = %v", err)
	}
	sent := len(transport.events())
	if err := tracker.Flush(background); err != nil {
		t.Fatalf("Flush: %v", err)
	}
	// The oldest survive: what was sent, then exactly one buffer's worth in order.
	numbers(t, transport.events(), sent+astrolab.MaxBufferedEvents)
	lines := logger.all()
	want := fmt.Sprintf("events=%d", 1000-sent)
	if len(lines) != 1 || !strings.Contains(lines[0], "buffer cap") || !strings.Contains(lines[0], want) {
		t.Errorf("log = %q, want one overflow warning with %s", lines, want)
	}
}

func TestTheBufferIsCappedAndTrackDoesNoIO(t *testing.T) {
	transport, logger := &recorder{}, &syncLogger{}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, Log: logger})
	trackN(t, tracker, 0, astrolab.MaxBufferedEvents+25, 0)
	if transport.calls() != 0 || len(logger.all()) != 0 {
		t.Fatal("Track did I/O")
	}
	if err := tracker.Flush(background); err != nil {
		t.Fatalf("Flush: %v", err)
	}
	numbers(t, transport.events(), astrolab.MaxBufferedEvents)
	if lines := logger.all(); len(lines) != 1 || !strings.Contains(lines[0], "events=25") {
		t.Errorf("log = %q", lines)
	}
}

func signalling() (*recorder, chan int) {
	sent := make(chan int, 16)
	transport := &recorder{}
	transport.before = func(call int) error { sent <- call; return nil }
	return transport, sent
}

func TestTheIntervalFlushes(t *testing.T) {
	transport, sent := signalling()
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, FlushInterval: 5 * time.Millisecond})
	defer tracker.Close(background)
	trackN(t, tracker, 0, 1, 0)
	receive(t, sent, "the interval flush")
}

func TestHalfACapWakesTheFlusher(t *testing.T) {
	transport, sent := signalling()
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, FlushInterval: time.Hour})
	defer tracker.Close(background)
	trackN(t, tracker, 0, astrolab.MaxBufferedEvents/2, 0)
	receive(t, sent, "the half-cap flush")
}

func TestABackgroundFailureIsLogged(t *testing.T) {
	logged := make(chan string, 4)
	transport := &recorder{before: func(int) error { return &astrolab.UnavailableError{Message: "SENTINEL"} }}
	tracker := newTracker(t, astrolab.TrackerOptions{
		Transport: transport, FlushInterval: 5 * time.Millisecond, Log: chanLogger(logged),
	})
	defer tracker.Close(background)
	trackN(t, tracker, 0, 1, 0)
	line := receive(t, logged, "the warning")
	if !strings.Contains(line, "events=1") || !strings.Contains(line, "engine_unavailable") || strings.Contains(line, "SENTINEL") {
		t.Errorf("log = %q", line)
	}
}

type chanLogger chan string

func (c chanLogger) Printf(format string, v ...any) { c <- fmt.Sprintf(format, v...) }

func TestCloseDuringABackgroundFlushSendsEverythingOnce(t *testing.T) {
	transport := &recorder{}
	before, entered, release := gate()
	transport.before = before
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, FlushInterval: 5 * time.Millisecond})
	trackN(t, tracker, 0, 1, 0)
	receive(t, entered, "the background send")
	trackN(t, tracker, 1, 2, 0)

	closed := make(chan error, 1)
	go func() { closed <- tracker.Close(background) }()
	close(release)
	if err := receive(t, closed, "Close"); err != nil {
		t.Fatalf("Close: %v", err)
	}
	if !tracker.Stopped() {
		t.Error("the background goroutine outlived Close")
	}
	numbers(t, transport.events(), 3)
}

func TestACancelledCloseKeepsTheRemainderForAnotherClose(t *testing.T) {
	transport, logger := &recorder{}, &syncLogger{}
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: transport, Log: logger, FlushInterval: time.Hour})
	trackN(t, tracker, 0, 3, 0)
	cancelled, cancel := context.WithCancel(background)
	cancel()
	if err := tracker.Close(cancelled); !errors.Is(err, context.Canceled) {
		t.Fatalf("Close = %v", err)
	}
	if !tracker.Stopped() {
		t.Error("the background goroutine outlived Close")
	}
	if lines := logger.all(); len(lines) != 1 || !strings.Contains(lines[0], "events=3") {
		t.Errorf("log = %q, want the unsent count", lines)
	}
	if err := tracker.Close(background); err != nil {
		t.Fatalf("Close: %v", err)
	}
	numbers(t, transport.events(), 3)
}

func TestTrackerOverTheCLISendsNDJSON(t *testing.T) {
	binary, logPath := fakeBinary(t)
	tracker := newTracker(t, astrolab.TrackerOptions{Transport: astrolab.NewCLITransport(binary)})
	trackN(t, tracker, 0, 2, 0)
	if err := tracker.Close(background); err != nil {
		t.Fatalf("Close: %v", err)
	}
	calls := readCalls(t, logPath)
	if len(calls) != 1 || calls[0].Argv[0] != "ingest" || strings.Count(calls[0].Stdin, "\n") != 2 ||
		!strings.HasPrefix(calls[0].Stdin, `{"event":"bulk",`) {
		t.Errorf("calls = %+v", calls)
	}
}

// rejecting answers every ingest as an engine that refused the events in entries.
type rejecting []any

func (r rejecting) Send(string, map[string]any) (*astrolab.Response, error) {
	return &astrolab.Response{Result: map[string]any{"accepted": json.Number("1"), "rejected": []any(r)}, Transport: "cli"}, nil
}

func rejection(code any) map[string]any {
	return map[string]any{"index": json.Number("0"), "error": map[string]any{
		"code":    code,
		"message": "SECRET message /var/lib/astrolab",
		"details": map[string]any{"field": "SECRET-detail"},
	}}
}

func TestFlushWarnsOncePerBatchAboutEventsTheEngineRejected(t *testing.T) {
	log := &syncLogger{}
	tracker := newTracker(t, astrolab.TrackerOptions{Log: log, Transport: rejecting{
		rejection("money_must_be_minor_units"), rejection("spec_invalid"), rejection("money_must_be_minor_units"),
		rejection("/etc/SECRET"), rejection(strings.Repeat("a", 65)), rejection("spec_invalid\n"), rejection(nil),
		"not an object",
	}})
	if err := tracker.Track(context.Background(), "signup", astrolab.Props{"plan": "SECRET-value"}); err != nil {
		t.Fatal(err)
	}

	// The batch was delivered: a rejection is not a failure of Flush.
	if err := tracker.Flush(context.Background()); err != nil {
		t.Fatalf("flush: %v", err)
	}
	want := "astrolab ingest: events were rejected by the engine (events=8 codes=money_must_be_minor_units,spec_invalid,unknown)"
	if lines := log.all(); len(lines) != 1 || lines[0] != want {
		t.Fatalf("logged %q, want one line %q", lines, want)
	}
}

func TestFlushSaysNothingWhenTheEngineRejectedNothing(t *testing.T) {
	log := &syncLogger{}
	tracker := newTracker(t, astrolab.TrackerOptions{Log: log, Transport: rejecting{}})
	if err := tracker.Track(context.Background(), "signup", nil); err != nil {
		t.Fatal(err)
	}
	if err := tracker.Flush(context.Background()); err != nil {
		t.Fatal(err)
	}
	if lines := log.all(); len(lines) != 0 {
		t.Fatalf("logged %q", lines)
	}
}
