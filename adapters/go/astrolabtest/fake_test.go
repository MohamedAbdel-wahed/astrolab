package astrolabtest_test

import (
	"fmt"
	"strings"
	"testing"

	laravel "go.laravel.com"
	"go.laravel.com/laraveltest"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
	"github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go/astrolabtest"
)

type byCity struct{}

func (byCity) Name() string { return "orders-by-city" }
func (byCity) Query(q astrolab.Query) astrolab.Query {
	return q.Events("order_paid").Count("orders").GroupBy("city")
}

func newApp(t *testing.T) *laraveltest.Client {
	t.Helper()
	return laraveltest.New(t, laravel.Options{
		Packages: []laravel.Package{astrolab.NewPackage(func(s *astrolab.Settings) {
			s.Reports = []astrolab.Report{byCity{}}
		})},
	})
}

// recorder is a testing.TB that keeps what an assertion reported.
type recorder struct {
	testing.TB
	failures []string
}

func (r *recorder) Helper() {}
func (r *recorder) Errorf(format string, args ...any) {
	r.failures = append(r.failures, fmt.Sprintf(format, args...))
}

func TestTheFakeRecordsTrackedEvents(t *testing.T) {
	client := newApp(t)
	fake := astrolabtest.New(t, client)

	if err := astrolab.Track(client.Context(), "order_paid", astrolab.Props{"amount": 450, "city": "Cairo", "user_id": 7}); err != nil {
		t.Fatal(err)
	}

	fake.AssertTracked("order_paid", func(e astrolabtest.Event) bool {
		return e.UserID == "7" && e.Props["amount"] == int64(450) && e.Props["city"] == "Cairo"
	})
	fake.AssertTrackedCount("order_paid", 1)
	fake.AssertNotTracked("refund")
}

// An assertion that cannot fail is a defect.
func TestTheFakesAssertionsFail(t *testing.T) {
	client := newApp(t)
	report := &recorder{TB: t}
	fake := astrolabtest.New(report, client)

	fake.AssertNothingTracked()
	if len(report.failures) != 0 {
		t.Fatalf("nothing was tracked: %v", report.failures)
	}
	if err := astrolab.TrackerFrom(client.Context()).Track(t.Context(), "seen", nil); err != nil {
		t.Fatal(err)
	}
	fake.AssertTracked("missing")
	fake.AssertTracked("seen", func(astrolabtest.Event) bool { return false })
	fake.AssertNotTracked("seen")
	fake.AssertTrackedCount("seen", 2)
	fake.AssertNothingTracked()

	if len(report.failures) != 5 {
		t.Fatalf("%d failures, want 5: %v", len(report.failures), report.failures)
	}
}

func TestTheFakeStubsAReportsResult(t *testing.T) {
	client := newApp(t)
	fake := astrolabtest.New(t, client)
	fake.Report("orders-by-city",
		astrolab.Row{"city": "Cairo", "orders": 3, "rate": 0.5, "ok": true, "total": astrolabtest.Money{Minor: 45075, Currency: "EGP", Scale: 2}},
		astrolab.Row{"city": nil, "orders": 1, "rate": nil, "ok": false, "total": nil},
	)

	ctx := client.Context()
	query, err := astrolab.From(ctx).Report("orders-by-city")
	if err != nil {
		t.Fatal(err)
	}
	result, err := astrolab.From(ctx).Get(ctx, query.LastDays(7))
	if err != nil {
		t.Fatal(err)
	}

	first := result.Rows[0]
	if first["city"] != "Cairo" || first["orders"] != int64(3) || first["rate"] != 0.5 || first["ok"] != true || first["total"] != int64(45075) {
		t.Fatalf("row %#v", first)
	}
	if result.Rows[1]["city"] != nil || len(result.Rows) != 2 {
		t.Fatalf("rows %#v", result.Rows)
	}
	queries := fake.Queries()
	if len(queries) != 1 || queries[0]["report"] != "orders_by_city" {
		t.Fatalf("queries %v", queries)
	}
}

func TestAQueryWithoutAStubFailsAndAnyResultAnswersTheRest(t *testing.T) {
	client := newApp(t)
	fake := astrolabtest.New(t, client)
	ctx := client.Context()
	query := astrolab.New().Events("order_paid").Count("orders").LastDays(1)

	if _, err := astrolab.From(ctx).Get(ctx, query); err == nil || !strings.Contains(err.Error(), "no result") {
		t.Fatalf("got %v", err)
	}

	fake.Result(astrolab.Row{"orders": 9})
	result, err := astrolab.From(ctx).Get(ctx, query)
	if err != nil || result.Rows[0]["orders"] != int64(9) {
		t.Fatalf("got %v %v", result, err)
	}
}

func TestTheFakeStubsLogEntries(t *testing.T) {
	client := newApp(t)
	fake := astrolabtest.New(t, client)
	ask := func() (*astrolab.LogEntries, error) {
		return astrolab.From(client.Context()).Entries(client.Context(), astrolab.EntriesRequest{Source: "app_log", Levels: []string{"error"}})
	}
	if _, err := ask(); err == nil || !strings.Contains(err.Error(), "LogEntries") {
		t.Fatalf("an unstubbed question: %v", err)
	}
	fake.LogEntries(map[string]any{"id": "1-0", "message": "boom", "status": 500})
	answer, err := ask()
	if err != nil {
		t.Fatal(err)
	}
	if len(answer.Entries) != 1 || answer.Entries[0]["message"] != "boom" || !answer.Complete || answer.Source != "app_log" {
		t.Errorf("answer %+v", answer)
	}
	if asked := fake.AskedEntries(); len(asked) != 2 || asked[1]["source"] != "app_log" {
		t.Errorf("asked %v", asked)
	}
}
