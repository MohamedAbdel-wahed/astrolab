package astrolab_test

import (
	"context"
	"errors"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/config"
	"go.laravel.com/console"
	"go.laravel.com/laraveltest"
	"go.laravel.com/queue"
	"go.laravel.com/routing"
	"go.laravel.com/web"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// wire is the transport of an application under test: it records every op and answers what the
// test set.
type wire struct {
	mu     sync.Mutex
	ops    []string
	events []string
	result map[string]any
	err    error
}

func (w *wire) Send(op string, payload map[string]any) (*astrolab.Response, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.ops = append(w.ops, op)
	if w.err != nil {
		return nil, w.err
	}
	if events, ok := payload["events"].([]map[string]any); ok {
		for _, event := range events {
			name, _ := event["event"].(string)
			w.events = append(w.events, name)
		}
	}
	result := w.result
	if result == nil {
		result = map[string]any{}
	}
	return &astrolab.Response{Result: result, Transport: "socket"}, nil
}

func (w *wire) sent() []string {
	w.mu.Lock()
	defer w.mu.Unlock()
	return slices.Clone(w.events)
}

func (w *wire) sentOps() []string {
	w.mu.Lock()
	defer w.mu.Unlock()
	return slices.Clone(w.ops)
}

type dailyOrders struct{}

func (dailyOrders) Name() string { return "daily-orders" }
func (dailyOrders) Query(q astrolab.Query) astrolab.Query {
	return q.Events("order_paid").Count("orders")
}

// appCommand is an application's own command.
type appCommand struct {
	hosted bool
	run    func(ctx context.Context) error
}

func (c *appCommand) Name() string {
	if c.hosted {
		return "app:watch"
	}
	return "app:once"
}
func (*appCommand) Description() string { return "A command of the application" }
func (c *appCommand) LongRunning() bool { return c.hosted }
func (c *appCommand) WithTicks() bool   { return c.hosted }
func (c *appCommand) Run(ctx context.Context, _ *console.Console) error {
	return c.run(ctx)
}

type trackJob struct{}

func (trackJob) Handle(ctx context.Context) error {
	return astrolab.Track(ctx, "from_job", nil)
}

func options(transport astrolab.Transport, configure ...func(*astrolab.Settings)) laravel.Options {
	all := append([]func(*astrolab.Settings){func(s *astrolab.Settings) {
		s.Transport = transport
		s.Reports = []astrolab.Report{dailyOrders{}}
	}}, configure...)
	return laravel.Options{Packages: []laravel.Package{astrolab.NewPackage(all...)}}
}

// recordedAtFinish runs in a unit of work: it tracks one event and returns how many events had
// been sent once the callbacks registered before this one had run.
func trackThenLook(w *wire, name string, seen *int) func(ctx context.Context) error {
	return func(ctx context.Context) error {
		if err := astrolab.Track(ctx, name, nil); err != nil {
			return err
		}
		laravel.OnFinish(ctx, func(context.Context) error {
			*seen = len(w.sent())
			return nil
		})
		return nil
	}
}

func TestThePackageRegistersTheClientAndTracker(t *testing.T) {
	client := laraveltest.New(t, options(&wire{}))
	ctx := client.Context()

	if got := astrolab.From(ctx).ReportNames(); !slices.Equal(got, []string{"daily-orders"}) {
		t.Fatalf("reports = %v", got)
	}
	if astrolab.TrackerFrom(ctx) == nil {
		t.Fatal("no tracker service")
	}
}

func TestRegisterIsIdempotent(t *testing.T) {
	opts := options(&wire{})
	opts.Config, opts.Env = laraveltest.Config(), config.NewEnv(nil)

	if _, err := laravel.Migrations(opts); err != nil {
		t.Fatalf("Migrations: %v", err)
	}
	for range 2 {
		app, err := laravel.New(opts)
		if err != nil {
			t.Fatalf("New: %v", err)
		}
		_ = app.Close()
	}
}

func TestABadSettingStopsTheApplicationAndIsNamedWithoutItsValue(t *testing.T) {
	const secret = "/srv/secret-value"
	cases := []struct {
		key       string
		env       map[string]string
		configure func(*astrolab.Settings)
	}{
		{key: "ASTROLAB_MODE", env: map[string]string{"ASTROLAB_MODE": secret}},
		{key: "ASTROLAB_FLUSH_INTERVAL", env: map[string]string{"ASTROLAB_FLUSH_INTERVAL": secret}},
		{key: "ASTROLAB_SCHEDULE", env: map[string]string{"ASTROLAB_SCHEDULE": secret}},
		{key: "mode", configure: func(s *astrolab.Settings) { s.Mode = secret }},
		{key: "flush_interval", configure: func(s *astrolab.Settings) { s.FlushInterval = -time.Second }},
		{key: "binary", configure: func(s *astrolab.Settings) { s.Binary = "" }},
		{key: "socket", configure: func(s *astrolab.Settings) { s.Socket = "" }},
		{key: "root", configure: func(s *astrolab.Settings) { s.Root = "" }},
		{key: "sources.events.money", configure: func(s *astrolab.Settings) {
			s.Sources["events"] = astrolab.Source{Kind: "events", Money: map[string]astrolab.Money{secret: {Currency: "EGP", Scale: 2}}}
		}},
	}
	for _, tc := range cases {
		t.Run(tc.key, func(t *testing.T) {
			var configure []func(*astrolab.Settings)
			if tc.configure != nil {
				configure = append(configure, tc.configure)
			}
			_, err := laravel.New(laravel.Options{
				Config:   laraveltest.Config(),
				Env:      config.NewEnv(tc.env),
				Packages: []laravel.Package{astrolab.NewPackage(configure...)},
			})
			var bad *astrolab.ConfigError
			if !errors.As(err, &bad) {
				t.Fatalf("got %v, want a *ConfigError", err)
			}
			if bad.Key != tc.key || bad.Code != astrolab.CodeConfiguration {
				t.Errorf("key %q code %q", bad.Key, bad.Code)
			}
			if strings.Contains(err.Error(), "secret") || strings.Contains(err.Error(), "/srv") {
				t.Errorf("the error quotes the value: %v", err)
			}
		})
	}
}

func TestAReportNameCollisionStopsTheApplication(t *testing.T) {
	_, err := laravel.New(laravel.Options{
		Config: laraveltest.Config(),
		Env:    config.NewEnv(nil),
		Packages: []laravel.Package{astrolab.NewPackage(func(s *astrolab.Settings) {
			s.Reports = []astrolab.Report{dailyOrders{}, dailyOrders{}}
		})},
	})
	var collision *astrolab.ReportError
	if !errors.As(err, &collision) || collision.Code != astrolab.CodeReportNameCollision {
		t.Fatalf("got %v", err)
	}
}

func TestAHandlerTracksThroughItsRequest(t *testing.T) {
	transport := &wire{}
	opts := options(transport)
	opts.Routes.Web = func(route *routing.Router, _ *config.Config) {
		route.Get("/pay", func(r *web.Request) *web.Response {
			if err := astrolab.Track(r, "order_paid", astrolab.Props{"amount": 100}); err != nil {
				return web.Fail(err)
			}
			return web.Text("ok")
		})
	}

	laraveltest.New(t, opts).Get("/pay").AssertOK()

	if got := transport.sent(); !slices.Equal(got, []string{"order_paid"}) {
		t.Fatalf("sent %v", got)
	}
}

func TestAOneOffCommandSendsItsEventsWhenItFinishes(t *testing.T) {
	transport := &wire{}
	seen := -1
	opts := options(transport)
	opts.Commands = []laravel.Command{&appCommand{run: trackThenLook(transport, "from_command", &seen)}}

	laraveltest.New(t, opts).Command("app:once").AssertSuccessful()

	if seen != 1 {
		t.Fatalf("%d events sent when the command finished, want 1", seen)
	}
}

func TestAQueuedJobTracks(t *testing.T) {
	transport := &wire{}
	opts := options(transport)
	opts.Jobs = []any{trackJob{}}
	client := laraveltest.New(t, opts, laraveltest.Env(map[string]string{"QUEUE_CONNECTION": "sync"}))

	if _, err := queue.Dispatch(client.Context(), trackJob{}); err != nil {
		t.Fatal(err)
	}

	if got := transport.sent(); !slices.Equal(got, []string{"from_job"}) {
		t.Fatalf("sent %v", got)
	}
}

// A process that runs ticks leaves sending to the tick, so a request is not slowed by it, and
// sends what is left when it shuts down.
func TestAHostThatRunsTicksSendsFromTheTickAndAtShutdown(t *testing.T) {
	transport := &wire{}
	seen := -1
	opts := options(transport, func(s *astrolab.Settings) { s.FlushInterval = time.Hour })
	opts.Commands = []laravel.Command{&appCommand{hosted: true, run: trackThenLook(transport, "from_worker", &seen)}}

	laraveltest.New(t, opts).Command("app:watch").AssertSuccessful()

	if seen != 0 {
		t.Errorf("%d events sent as the command's work finished, want 0: the tick sends them", seen)
	}
	if got := transport.sent(); !slices.Equal(got, []string{"from_worker"}) {
		t.Fatalf("after shutdown, sent %v", got)
	}
}

// In a server the call that finds the buffer half full must not wait for the engine, and nothing
// tracked meanwhile is lost or sent twice.
func TestAHalfFullBufferIsSentBesideTheCallInAHost(t *testing.T) {
	before, entered, release := gate()
	transport := &recorder{before: before}
	opts := options(transport, func(s *astrolab.Settings) { s.FlushInterval = time.Hour })
	const events = astrolab.MaxBufferedEvents/2 + 100
	opts.Commands = []laravel.Command{&appCommand{hosted: true, run: func(ctx context.Context) error {
		// The engine answers only once every call has returned.
		defer close(release)
		done := make(chan error, 1)
		go func() {
			for i := range events {
				if err := astrolab.Track(ctx, "tracked", astrolab.Props{"i": i}); err != nil {
					done <- err
					return
				}
			}
			done <- nil
		}()
		if err := receive(t, done, "Track, which waited for the engine"); err != nil {
			return err
		}
		receive(t, entered, "the early flush")
		return nil
	}}}

	laraveltest.New(t, opts).Command("app:watch").AssertSuccessful()

	numbers(t, transport.events(), events)
}

// A one-off command has nobody to send for it: the call sends, and more than a buffer is kept.
func TestALongCommandLosesNothing(t *testing.T) {
	transport := &wire{}
	const events = 2*astrolab.MaxBufferedEvents + 7
	opts := options(transport)
	opts.Commands = []laravel.Command{&appCommand{run: func(ctx context.Context) error {
		for range events {
			if err := astrolab.Track(ctx, "tracked", nil); err != nil {
				return err
			}
		}
		return nil
	}}}

	laraveltest.New(t, opts).Command("app:once").AssertSuccessful()

	if got := len(transport.sent()); got != events {
		t.Fatalf("sent %d events, want %d", got, events)
	}
}

func TestTheServerFlushesTheTrackerWhenItShutsDown(t *testing.T) {
	transport := &wire{}
	opts := options(transport, func(s *astrolab.Settings) { s.FlushInterval = time.Hour })
	opts.Config, opts.Env = laraveltest.Config(), config.NewEnv(nil)
	app, err := laravel.New(opts)
	if err != nil {
		t.Fatal(err)
	}
	defer app.Close()
	if err := astrolab.TrackerFrom(app.Context(context.Background())).Track(context.Background(), "buffered", nil); err != nil {
		t.Fatal(err)
	}
	if got := transport.sent(); len(got) != 0 {
		t.Fatalf("sent %v before shutdown", got)
	}

	stopped, stop := context.WithCancel(context.Background())
	stop() // the server starts and is told to stop at once
	if err := app.Serve(stopped, "127.0.0.1:0"); err != nil {
		t.Fatal(err)
	}

	if got := transport.sent(); !slices.Equal(got, []string{"buffered"}) {
		t.Fatalf("after shutdown, sent %v", got)
	}
}

func TestTheFlushTickCanBeRunByName(t *testing.T) {
	transport := &wire{}
	client := laraveltest.New(t, options(transport))
	if err := astrolab.TrackerFrom(client.Context()).Track(context.Background(), "ticked", nil); err != nil {
		t.Fatal(err)
	}

	if err := client.Tick("astrolab:flush"); err != nil {
		t.Fatal(err)
	}

	if got := transport.sent(); !slices.Equal(got, []string{"ticked"}) {
		t.Fatalf("sent %v", got)
	}
}

// A context from App.Context has no unit of work to finish, which OnFinish panics on.
func TestTrackOutsideAUnitOfWorkSendsAtOnce(t *testing.T) {
	transport := &wire{}
	opts := options(transport)
	opts.Config, opts.Env = laraveltest.Config(), config.NewEnv(nil)
	app, err := laravel.New(opts)
	if err != nil {
		t.Fatal(err)
	}
	defer app.Close()

	if err := astrolab.Track(app.Context(context.Background()), "direct", nil); err != nil {
		t.Fatal(err)
	}

	if got := transport.sent(); !slices.Equal(got, []string{"direct"}) {
		t.Fatalf("sent %v", got)
	}
}

func TestTrackRefusesAFloatForADeclaredMoneyField(t *testing.T) {
	client := laraveltest.New(t, options(&wire{}))

	err := astrolab.Track(client.Context(), "order_paid", astrolab.Props{"amount": 4.5})

	var bad *astrolab.SpecError
	if !errors.As(err, &bad) || bad.Code != astrolab.CodeMoneyMustBeMinorUnits {
		t.Fatalf("got %v", err)
	}
}

func TestMaintenanceCommandsSendTheirOp(t *testing.T) {
	for _, op := range []string{"compact", "aggregate", "prune"} {
		t.Run(op, func(t *testing.T) {
			transport := &wire{result: map[string]any{"partitions": "3"}}
			client := laraveltest.New(t, options(transport))

			client.Command("astrolab:" + op).AssertSuccessful().AssertOutputContains(`{"partitions":"3"}`)

			if got := transport.sentOps(); !slices.Equal(got, []string{op}) {
				t.Fatalf("ops %v", got)
			}
		})
	}
}

func TestMaintenanceCommandsPassTheEnginesTypedErrorThrough(t *testing.T) {
	refused := &astrolab.EngineError{Code: "unsupported", Message: "aggregate is not available."}
	client := laraveltest.New(t, options(&wire{err: refused}))

	result := client.Command("astrolab:aggregate").AssertFailed()

	var engine *astrolab.EngineError
	if !errors.As(result.Err, &engine) || engine != refused {
		t.Fatalf("got %v", result.Err)
	}
}

func TestMaintenanceIsScheduledOnlyWhenAsked(t *testing.T) {
	laraveltest.New(t, options(&wire{})).Command("schedule:list").
		AssertSuccessful().
		AssertOutputMissing("astrolab:").
		AssertErrorOutputMissing("astrolab:")

	client := laraveltest.New(t, options(&wire{}), laraveltest.Env(map[string]string{"ASTROLAB_SCHEDULE": "true"}))
	result := client.Command("schedule:list").AssertSuccessful()
	for _, command := range []string{"astrolab:compact", "astrolab:prune"} {
		if !strings.Contains(result.Stdout+result.Stderr, command) {
			t.Errorf("%s is not scheduled:\n%s%s", command, result.Stdout, result.Stderr)
		}
	}
	// The engine does not aggregate yet, so a scheduled run would fail every time.
	result.AssertOutputMissing("astrolab:aggregate").AssertErrorOutputMissing("astrolab:aggregate")
}

// Without a goroutine of its own, the tracker must not fill up and drop events in a long run.
func TestALongCommandDoesNotOverflowTheBuffer(t *testing.T) {
	transport := &wire{}
	const total = astrolab.MaxBufferedEvents + 100
	opts := options(transport)
	opts.Commands = []laravel.Command{&appCommand{run: func(ctx context.Context) error {
		for range total {
			if err := astrolab.Track(ctx, "imported", nil); err != nil {
				return err
			}
		}
		return nil
	}}}

	laraveltest.New(t, opts).Command("app:once").AssertSuccessful()

	if got := len(transport.sent()); got != total {
		t.Fatalf("%d of %d events sent", got, total)
	}
}
