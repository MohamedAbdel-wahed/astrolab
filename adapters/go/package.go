package astrolab

import (
	"context"
	"path/filepath"
	"sync"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/schedule"
)

// flushTick is the name of the tick that sends buffered events.
const flushTick = "astrolab:flush"

// A Package installs Astrolab in a Laravel application:
//
//	Packages: []laravel.Package{astrolab.NewPackage(func(s *astrolab.Settings) {
//		s.Reports = []astrolab.Report{reports.DailyRevenue{}}
//	})},
//
// It registers a [*Client] and a [*Tracker] as services, the astrolab: console commands, a tick
// that sends buffered events and the dashboard's pages at /astrolab (see [Dashboard]).
type Package struct {
	configure []func(*Settings)
}

// NewPackage returns the package. Each configure function changes the settings read from the
// environment.
func NewPackage(configure ...func(*Settings)) *Package {
	return &Package{configure: configure}
}

// Register installs the package. A missing or unusable setting is a [*ConfigError] that names it.
func (p *Package) Register(app *laravel.Registrar) error {
	s, err := loadSettings(app, p.configure)
	if err != nil {
		return err
	}

	// The engine's transport is wrapped so that a test's fake can replace it for the client and
	// the tracker at once.
	engine, err := NewClient(s.Config)
	if err != nil {
		return err
	}
	transport := &SwappableTransport{transport: engine.Transport()}
	config := s.Config
	config.Transport = transport
	client, err := NewClient(config)
	if err != nil {
		return err
	}
	if err := client.RegisterReports(s.Reports...); err != nil {
		return err
	}
	// No goroutine that runs all the time: Laravel's ticks and units of work decide when to send.
	tracker, err := NewTracker(TrackerOptions{
		Transport: transport, MoneyFields: s.moneyFields(), Log: s.Log, FlushInterval: -1,
	})
	if err != nil {
		return err
	}

	app.Services(client)
	app.Services(tracker)
	if s.Enabled {
		app.Ticks(laravel.Tick{Name: flushTick, Every: s.FlushInterval, Run: tracker.Flush, RunOnShutdown: true})
	} else {
		tracker.off = true
	}

	install := &installation{
		settings: s, public: app.Config().App.PublicPath(), env: app.Env().String,
		base: app.Config().App.BasePath,
		home: filepath.Join(app.Config().App.BasePath, "storage", "astrolab"),
	}
	app.Commands(
		&installCommand{install: install},
		&makeReportCommand{install: install},
		&daemonCommand{install: install},
		&doctorCommand{install: install},
		&updateCommand{install: install},
		&maintenanceCommand{"compact", "Compact raw event files into Parquet partitions"},
		&maintenanceCommand{"aggregate", "Build hourly and daily rollups"},
		&pruneCommand{
			maintenanceCommand: maintenanceCommand{"prune", "Delete data older than the configured retention"},
			settings:           s,
		},
	)
	if s.dashboardOn() {
		if err := installDashboard(app, s, install, client, transport); err != nil {
			return err
		}
	}
	if s.ScheduleMaintenance && s.Enabled {
		// A task runs for at most the maintenance timeout, so its lock outlives it and no more: a
		// killed process delays the next run by little.
		lock := s.MaintenanceTimeout + time.Minute
		app.Schedule(func(_ context.Context, schedule *schedule.Schedule) {
			schedule.Command("astrolab:compact").DailyAt("03:00").WithoutOverlappingFor(lock)
			schedule.Command("astrolab:prune").DailyAt("04:00").WithoutOverlappingFor(lock)
		})
	}
	return nil
}

// From returns the client of ctx's application: pass a request, the ctx of a job, listener or
// command, or a test client's Context. It panics when the application did not list the package.
func From(ctx context.Context) *Client {
	return laravel.ServicesOf[*Client](ctx)
}

// TrackerFrom returns the tracker of ctx's application, as [From] does the client. An event
// tracked on it directly is sent by the next tick or [Track]; use Track.
func TrackerFrom(ctx context.Context) *Tracker {
	return laravel.ServicesOf[*Tracker](ctx)
}

// Track records an event. It returns an error only for an event that is refused.
//
// In a server, a queue worker or a command with ticks, the event is buffered and the flush tick
// sends it, at the latest during a graceful shutdown. Anywhere else (a one-off or scheduled
// command, a test) it is sent when the request, command or job finishes. When the buffer is half
// full it is sent early: in the first case beside the call, which does not wait, and otherwise by
// the call that fills it, so that a long command loses nothing. A batch that cannot be sent is
// logged and dropped.
func Track(ctx context.Context, name string, props Props) error {
	tracker := TrackerFrom(ctx)
	if tracker.off { // ASTROLAB_ENABLED=false: nothing is even checked
		return nil
	}
	if err := tracker.Track(ctx, name, props); err != nil {
		return err
	}
	_, hosted := laravel.CurrentHost(ctx)
	select {
	case <-tracker.wake: // the buffer is half full: send now rather than drop what follows
		if hosted {
			tracker.flushSoon()
			return nil
		}
	default:
		if hosted || flushWhenDone(ctx, tracker) {
			return nil
		}
	}
	_ = tracker.Flush(context.WithoutCancel(ctx)) // the tracker has logged what it dropped
	return nil
}

type flushKey struct{ tracker *Tracker }

// flushWhenDone has Laravel flush when ctx's unit of work finishes. It reports false for a
// context that has none (App.Context, or one already finished), on which OnFinishFor panics.
func flushWhenDone(ctx context.Context, tracker *Tracker) (registered bool) {
	defer func() {
		if recover() != nil {
			registered = false
		}
	}()
	laravel.OnFinishFor(ctx, flushKey{tracker}, func(ctx context.Context) error {
		// A command stopped by a signal must still send what it tracked.
		return tracker.Flush(context.WithoutCancel(ctx))
	})
	return true
}

// A SwappableTransport is the transport of an installed package's client and tracker. The
// astrolabtest package swaps a fake into it.
type SwappableTransport struct {
	mu        sync.RWMutex
	transport Transport
}

// Send passes the request to the current transport.
func (t *SwappableTransport) Send(op string, payload map[string]any) (*Response, error) {
	return t.Current().Send(op, payload)
}

// SendContext passes the request to the current transport, to stop waiting when ctx ends.
func (t *SwappableTransport) SendContext(ctx context.Context, op string, payload map[string]any) (*Response, error) {
	return sendContext(ctx, t.Current(), op, payload)
}

// Current returns the transport in use.
func (t *SwappableTransport) Current() Transport {
	t.mu.RLock()
	defer t.mu.RUnlock()
	return t.transport
}

// Swap replaces the transport.
func (t *SwappableTransport) Swap(transport Transport) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.transport = transport
}
