package astrolab_test

// The Go examples of docs/api-surface.md, compiled here so they cannot drift from the code.

import (
	"context"
	"errors"
	"fmt"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/web"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

type DailyRevenue struct{}

func (DailyRevenue) Name() string { return "daily-revenue" }

func (DailyRevenue) Query(q astrolab.Query) astrolab.Query {
	return q.Events("order_paid").Sum("amount", "revenue").GroupBy("city").Daily()
}

// In bootstrap/app.go.
func ExampleNewPackage() {
	_ = laravel.Options{
		Packages: []laravel.Package{astrolab.NewPackage(func(s *astrolab.Settings) {
			s.Reports = []astrolab.Report{DailyRevenue{}}
			s.Sources["nginx"] = astrolab.Source{
				Kind: "logs", Parser: "nginx_combined_request_time",
				BaseDir: "/var/log/nginx", Glob: "access.log*",
				EndpointRules: []string{"/users/:id"},
			}
			s.Limits = map[string]any{"timeout_ms": 10_000}
		})},
	}
}

func ExampleTrack() {
	_ = func(r *web.Request) *web.Response {
		// Amounts are integer minor units: 45075 is 450.75.
		err := astrolab.Track(r, "order_paid", astrolab.Props{"amount": 45075, "city": "Cairo"})
		if err != nil {
			return web.Fail(err)
		}
		return web.Text("Paid")
	}
}

func ExampleFrom() {
	_ = func(ctx context.Context, from, to time.Time) error {
		client := astrolab.From(ctx)

		query, err := client.Report("daily-revenue")
		if err != nil {
			return err
		}
		result, err := client.Get(ctx, query.BetweenTime(from, to))
		if err != nil {
			return err
		}
		for _, row := range result.Rows {
			fmt.Println(row["city"], row["revenue"])
		}

		if _, err := client.Get(ctx, query.LastDays(30).Cached(600)); err != nil {
			return err
		}
		_, err = client.Export(ctx, query.LastDays(30), "revenue.csv")
		return err
	}
}

func ExampleClient_Get() {
	_ = func(ctx context.Context) error {
		client := astrolab.From(ctx)
		queries := []astrolab.Query{
			astrolab.Funnel("product_viewed", "added_to_cart", "order_paid").
				Identity("user_id").Within("1 day").LastDays(30),
			astrolab.Retention("user_signed_up").Identity("user_id").ReturnEvent("order_paid").
				Weekly().Days(1, 7, 30).LastDays(90),
			astrolab.OnLogs("nginx").SlowestEndpoints(10).LastHours(24),
			astrolab.OnLogs("nginx").ErrorRate().ByEndpoint().LastHours(24),
			client.Security().FailedLogins().Threshold(20, "gte").PerMinutes(10).LastHours(24),
			astrolab.New().WhereEq("city", "Cairo").CountDistinct("user_id", "users").Monthly().LastMonths(6),
		}
		for _, query := range queries {
			if _, err := client.Get(ctx, query); err != nil {
				return err
			}
		}
		return nil
	}
}

func ExampleEngineError() {
	err := error(&astrolab.EngineError{Code: astrolab.CodeTooBusy})

	var engine *astrolab.EngineError
	if errors.As(err, &engine) {
		fmt.Println(engine.Code)
	}
	fmt.Println(errors.Is(err, &astrolab.EngineError{Code: astrolab.CodeTooBusy}))
	// Output:
	// too_busy
	// true
}
