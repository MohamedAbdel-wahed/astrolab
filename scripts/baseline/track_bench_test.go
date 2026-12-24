// Copied into adapters/go by scripts/baseline/track.sh and removed again: astrolab.Track through
// an installed package, called from an HTTP handler.
package astrolab_test

import (
	"context"
	"fmt"
	"math"
	"os"
	"slices"
	"strconv"
	"sync"
	"testing"
	"time"

	"go.laravel.com/config"
	"go.laravel.com/laraveltest"
	"go.laravel.com/routing"
	"go.laravel.com/web"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

func benchProps(i int) astrolab.Props {
	return astrolab.Props{"amount": 45075 + i%997, "city": "Cairo", "user_id": "u" + strconv.Itoa(i%200000),
		"product_id": "p" + strconv.Itoa(i%2000), "coupon": "SPRING", "path": "/checkout/confirm"}
}

func benchReport(scenario string, ns []int64) {
	slices.Sort(ns)
	at := func(q float64) float64 {
		return float64(ns[max(0, int(math.Ceil(q*float64(len(ns))))-1)]) / 1000
	}
	fmt.Printf("RESULT|go|%s|%d|%.2f|%.2f|%.2f|%.1f\n", scenario, len(ns), at(0.5), at(0.99), at(0.999),
		float64(ns[len(ns)-1])/1000)
}

func TestBenchTrack(t *testing.T) {
	mode := os.Getenv("TRACK_MODE")
	if mode == "" {
		t.Skip("run by scripts/baseline/track.sh")
	}
	const calls, batch = 100_000, 2000
	work := func(r context.Context) {
		tracker := astrolab.TrackerFrom(r)
		flush := func() {
			if err := tracker.Flush(context.Background()); err != nil {
				t.Error(err)
			}
		}
		one := func(i int) int64 {
			p := benchProps(i)
			start := time.Now()
			err := astrolab.Track(r, "order_paid", p)
			d := time.Since(start).Nanoseconds()
			if err != nil {
				t.Error(err)
			}
			return d
		}
		ns := make([]int64, calls)
		switch mode {
		case "latency":
			var flushes []int64
			for i := range calls {
				ns[i] = one(i)
				if i%batch == batch-1 {
					start := time.Now()
					flush()
					flushes = append(flushes, time.Since(start).Nanoseconds())
				}
			}
			benchReport("single caller", ns)
			benchReport("Flush() of 2000 events (not part of Track)", flushes)

			const callers = 8
			for round := range calls / batch {
				var wg sync.WaitGroup
				for c := range callers {
					wg.Add(1)
					go func() {
						defer wg.Done()
						for j := range batch / callers {
							i := round*batch + c*(batch/callers) + j
							ns[i] = one(i)
						}
					}()
				}
				wg.Wait()
				flush()
			}
			benchReport("8 concurrent callers (goroutines)", ns)

			// As an application that only calls Track: the call that finds the buffer half full
			// sends it.
			for i := range calls {
				ns[i] = one(i)
			}
			var sending []int64
			for _, d := range ns {
				if d > 1_000_000 {
					sending = append(sending, d)
				}
			}
			slow := len(sending)
			benchReport("single caller, no flush from outside", ns)
			fmt.Printf("calls over 1 ms in that run: %d of %d\n", slow, calls)
			if slow > 0 {
				benchReport("only those calls over 1 ms", sending)
			}
		case "trace", "trace-halffull":
			one(0)
			n := 2000
			if mode == "trace-halffull" {
				n = 2600
			}
			flush()
			os.Stat("/nonexistent/ASTRO_BEGIN")
			for i := range n {
				one(i)
			}
			if os.Getenv("TRACK_SABOTAGE") != "" {
				_ = os.WriteFile(os.TempDir()+"/sabotage", []byte("x"), 0o600)
			}
			os.Stat("/nonexistent/ASTRO_END")
		}
	}

	opts := options(nil, func(s *astrolab.Settings) {
		s.Transport = nil
		s.Mode = astrolab.ModeCLI
		s.Binary = os.Getenv("TRACK_ENGINE")
		s.Root = os.Getenv("TRACK_STORE")
	})
	opts.Config, opts.Env = laraveltest.Config(), config.NewEnv(nil)
	opts.Routes.Web = func(route *routing.Router, _ *config.Config) {
		route.Get("/pay", func(r *web.Request) *web.Response {
			work(r)
			return web.Text("ok")
		})
	}
	laraveltest.New(t, opts).Get("/pay").AssertOK()
}
