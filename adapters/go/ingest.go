package astrolab

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// MaxBufferedEvents caps the in-memory buffer, so a runaway loop cannot exhaust memory. Events
// beyond it are counted and reported at the next flush, not stored.
const MaxBufferedEvents = 5000

// ingestBudget is what one chunk of events may occupy: the frame cap less the envelope.
const ingestBudget = MaxRequestBytes - 512

// A TrackerClosedError is returned by Track after Close.
type TrackerClosedError struct{}

func (e *TrackerClosedError) Error() string { return "astrolab: the tracker is closed." }

// TrackerOptions configure a [Tracker].
type TrackerOptions struct {
	// Transport receives the batches. Required.
	Transport Transport
	// MoneyFields are the declared money fields; each must be tracked as an integer.
	MoneyFields []string
	// Log, when set, records dropped events: counts and error codes, never contents.
	Log Logger
	// FlushInterval is how often the background goroutine flushes. Zero means one second; a
	// negative value starts no goroutine, so only Flush and Close send.
	FlushInterval time.Duration
}

// A Tracker buffers events in memory and sends them in batches. Nothing is ever written to disk:
// a batch that cannot be sent is dropped with a warning, and events the engine rejects are
// reported in one. `ingest` is not idempotent, so a batch
// handed to the Transport is never sent again. All methods are safe for concurrent use.
type Tracker struct {
	transport   Transport
	moneyFields []string
	log         Logger

	mu       sync.Mutex
	events   [][]byte // each one encoded JSON object
	overflow int
	closed   bool
	off      bool // the package's main switch is off; written only before the tracker is shared

	sending chan struct{}      // holds a token while a flush runs
	wake    chan struct{}      // asks the background goroutine to flush early
	soon    atomic.Bool        // a flush started by flushSoon has not finished
	stop    context.CancelFunc // stops the background goroutine; nil without one
	done    chan struct{}      // closed when it has exited
}

// NewTracker returns a Tracker. Call [Tracker.Close] to send what is left and stop its goroutine.
func NewTracker(options TrackerOptions) (*Tracker, error) {
	if options.Transport == nil {
		return nil, errors.New("astrolab: TrackerOptions.Transport is required.")
	}
	t := &Tracker{
		transport:   options.Transport,
		moneyFields: slices.Clone(options.MoneyFields),
		log:         options.Log,
		sending:     make(chan struct{}, 1),
		wake:        make(chan struct{}, 1),
	}
	interval := options.FlushInterval
	if interval == 0 {
		interval = time.Second
	}
	if interval > 0 {
		ctx, cancel := context.WithCancel(context.Background())
		t.stop, t.done = cancel, make(chan struct{})
		go t.run(ctx, interval)
	}
	return t, nil
}

// Track buffers one event. It does no I/O and never waits for a flush. ctx is not consulted: an
// event that happened is recorded even if the request that caused it has been cancelled.
func (t *Tracker) Track(_ context.Context, name string, props Props) error {
	if t.off {
		return nil
	}
	body, err := encodeEvent(name, props, t.moneyFields)
	if err != nil {
		return err
	}

	t.mu.Lock()
	defer t.mu.Unlock()
	if t.closed {
		return &TrackerClosedError{}
	}
	if len(t.events) >= MaxBufferedEvents {
		t.overflow++
		return nil
	}
	t.events = append(t.events, body)
	if len(t.events) >= MaxBufferedEvents/2 {
		select {
		case t.wake <- struct{}{}:
		default:
		}
	}
	return nil
}

// Flush sends what is buffered, in chunks that each fit one request frame, after any flush
// already running. A failed chunk is dropped and its error returned.
//
// Events the engine rejects are not an error: their batch was delivered and the rest of it stored.
// Each such batch logs one warning with their number and error codes.
//
// ctx is honoured while waiting and between chunks; chunks not yet sent stay buffered. It cannot
// interrupt a send in progress, which the Transport's own timeouts bound.
func (t *Tracker) Flush(ctx context.Context) error {
	select {
	case t.sending <- struct{}{}:
	case <-ctx.Done():
		return ctx.Err()
	}
	defer func() { <-t.sending }()

	t.mu.Lock()
	pending, overflow := t.events, t.overflow
	t.events, t.overflow = nil, 0
	t.mu.Unlock()

	if overflow > 0 {
		t.warn("events exceeded the in-memory buffer cap and were dropped", overflow)
	}

	var failures []error
	for len(pending) > 0 {
		if err := ctx.Err(); err != nil {
			t.restore(pending)
			return errors.Join(append(failures, err)...)
		}

		chunk, rest, oversized := nextChunk(pending)
		pending = rest
		if oversized > 0 {
			t.warn("events larger than the 256 KiB frame cap were dropped", oversized)
		}
		if len(chunk) == 0 {
			continue
		}

		err := t.send(chunk)
		if err == nil {
			continue
		}
		failures = append(failures, err)

		// With no transport left, trying every other chunk would only repeat the failure (and
		// its timeout): drop the whole batch, once.
		var unavailable *UnavailableError
		if errors.As(err, &unavailable) {
			t.warn("batch dropped: "+errorCode(err), len(chunk)+len(pending))
			break
		}
		t.warn("batch dropped: "+errorCode(err), len(chunk))
	}
	return errors.Join(failures...)
}

// flushSoon flushes on a goroutine of its own, at most one at a time, so that the caller does not
// wait. A Flush at shutdown waits for one that is sending.
func (t *Tracker) flushSoon() {
	if !t.soon.CompareAndSwap(false, true) {
		return
	}
	go func() {
		defer t.soon.Store(false)
		// Nobody receives this error; Flush has already logged what it dropped.
		_ = t.Flush(context.Background())
	}()
}

// Close refuses further events, stops the background goroutine, waits for it, and flushes the
// remainder. If ctx ends first the unsent events stay buffered, and Close may be called again.
func (t *Tracker) Close(ctx context.Context) error {
	t.mu.Lock()
	t.closed = true
	t.mu.Unlock()

	if t.stop != nil {
		t.stop()
		<-t.done
	}

	err := t.Flush(ctx)

	t.mu.Lock()
	left := len(t.events)
	t.mu.Unlock()
	if left > 0 {
		t.warn("closed with events still unsent", left)
	}
	return err
}

func (t *Tracker) run(ctx context.Context, interval time.Duration) {
	defer close(t.done)
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		case <-t.wake:
		}
		// Nobody receives this error; Flush has already logged what it dropped.
		_ = t.Flush(ctx)
	}
}

// restore puts unsent events back in front of anything tracked since, dropping the newest beyond
// the cap.
func (t *Tracker) restore(unsent [][]byte) {
	t.mu.Lock()
	defer t.mu.Unlock()
	events := append(slices.Clip(unsent), t.events...)
	if excess := len(events) - MaxBufferedEvents; excess > 0 {
		t.overflow += excess
		events = events[:MaxBufferedEvents]
	}
	t.events = events
}

// nextChunk takes the events that fit one frame. One that cannot fit even alone is skipped and
// counted, never truncated: truncation is the core's job.
func nextChunk(events [][]byte) (chunk, rest [][]byte, oversized int) {
	size := 0
	for i, event := range events {
		bytes := len(event) + 1
		if bytes > ingestBudget {
			oversized++
			continue
		}
		if size+bytes > ingestBudget {
			return chunk, events[i:], oversized
		}
		chunk = append(chunk, event)
		size += bytes
	}
	return chunk, nil, oversized
}

// send hands one chunk to the transport. A panic there becomes an error.
func (t *Tracker) send(chunk [][]byte) (err error) {
	events := make([]map[string]any, len(chunk))
	for i, body := range chunk {
		if err := decodeJSON(body, &events[i]); err != nil {
			return &ProtocolError{Message: "cannot decode a buffered event."}
		}
	}
	defer func() {
		if recover() != nil {
			err = errors.New("astrolab: the transport panicked while sending a batch.")
		}
	}()
	response, err := t.transport.Send("ingest", map[string]any{"events": events})
	if err == nil && response != nil {
		t.reportRejected(response.Result)
	}
	return err
}

var rejectionCode = regexp.MustCompile(`^[a-z_]{1,64}$`)

// reportRejected logs one warning per batch for what the engine refused. Only codes are read from
// the ingest result: its messages and details are never logged.
func (t *Tracker) reportRejected(result map[string]any) {
	rejected, _ := result["rejected"].([]any)
	if len(rejected) == 0 {
		return
	}
	var codes []string
	for _, entry := range rejected {
		object, _ := entry.(map[string]any)
		failure, _ := object["error"].(map[string]any)
		code, _ := failure["code"].(string)
		if !rejectionCode.MatchString(code) {
			code = "unknown"
		}
		if !slices.Contains(codes, code) {
			codes = append(codes, code)
		}
	}
	if t.log != nil {
		t.log.Printf("astrolab ingest: events were rejected by the engine (events=%d codes=%s)",
			len(rejected), strings.Join(codes, ","))
	}
}

// errorCode names a failure without its message, which may carry paths or event data.
func errorCode(err error) string {
	var engine *EngineError
	var unavailable *UnavailableError
	switch {
	case errors.As(err, &engine):
		return engine.Code
	case errors.As(err, &unavailable):
		return CodeEngineUnavailable
	}
	return fmt.Sprintf("%T", err)
}

func (t *Tracker) warn(what string, events int) {
	if t.log != nil {
		t.log.Printf("astrolab ingest: %s (events=%d)", what, events)
	}
}
