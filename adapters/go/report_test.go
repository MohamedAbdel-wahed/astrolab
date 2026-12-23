package astrolab_test

import (
	"errors"
	"slices"
	"strings"
	"testing"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

type dailyRevenue struct{}

func (dailyRevenue) Name() string { return "daily-revenue" }
func (dailyRevenue) Query(q astrolab.Query) astrolab.Query {
	return q.Events("order_paid").Sum("amount", "").GroupBy("city").Daily()
}

type otherRevenue struct{ dailyRevenue }

type named string

func (n named) Name() string                          { return string(n) }
func (n named) Query(q astrolab.Query) astrolab.Query { return q }

func emptyClient(t *testing.T) *astrolab.Client {
	t.Helper()
	return clientFor(t, astrolab.Config{Transport: &recordingTransport{}})
}

func wantReportError(t *testing.T, err error, code string) *astrolab.ReportError {
	t.Helper()
	var reportErr *astrolab.ReportError
	if !errors.As(err, &reportErr) {
		t.Fatalf("err = %#v, want *ReportError", err)
	}
	if reportErr.Code != code {
		t.Errorf("code = %q, want %q", reportErr.Code, code)
	}
	return reportErr
}

func TestARegisteredReportBuildsItsNamedQuery(t *testing.T) {
	client := emptyClient(t)
	if err := client.RegisterReports(dailyRevenue{}, named("q4-revenue")); err != nil {
		t.Fatalf("RegisterReports: %v", err)
	}
	query, err := client.Report("daily-revenue")
	if err != nil {
		t.Fatalf("Report: %v", err)
	}
	expectSameSpec(t, query.Between(from, to).Cached(600).ExportAs("revenue.csv"), "export-revenue-csv")
}

func TestAnUnknownReportIsTyped(t *testing.T) {
	_, err := emptyClient(t).Report("nope")
	wantReportError(t, err, astrolab.CodeUnknownReport)
}

func TestADuplicateNameNamesBothTypesAndRegistersNothing(t *testing.T) {
	t.Run("in one call", func(t *testing.T) {
		client := emptyClient(t)
		err := client.RegisterReports(named("checkout"), dailyRevenue{}, otherRevenue{})
		message := wantReportError(t, err, astrolab.CodeReportNameCollision).Error()
		for _, want := range []string{"astrolab_test.dailyRevenue", "astrolab_test.otherRevenue", "daily-revenue"} {
			if !strings.Contains(message, want) {
				t.Errorf("message %q does not name %s", message, want)
			}
		}
		if _, err := client.Report("checkout"); err == nil {
			t.Error("a refused call registered part of its list")
		}
	})

	t.Run("across calls", func(t *testing.T) {
		client := emptyClient(t)
		if err := client.RegisterReports(dailyRevenue{}); err != nil {
			t.Fatalf("RegisterReports: %v", err)
		}
		err := client.RegisterReports(otherRevenue{})
		message := wantReportError(t, err, astrolab.CodeReportNameCollision).Error()
		if !strings.Contains(message, "astrolab_test.dailyRevenue") || !strings.Contains(message, "astrolab_test.otherRevenue") {
			t.Errorf("message %q does not name both types", message)
		}
	})
}

func TestInvalidReportNamesAreRefused(t *testing.T) {
	names := []string{"", "Daily", "daily_revenue", "daily revenue", "-a", "a-", "a--b", "4th", "a.b", "a\n", strings.Repeat("a", 65)}
	for _, name := range names {
		err := emptyClient(t).RegisterReports(named(name))
		wantReportError(t, err, astrolab.CodeInvalidReportName)
	}
	wantReportError(t, emptyClient(t).RegisterReports(nil), astrolab.CodeInvalidReportName)
	if err := emptyClient(t).RegisterReports(named(strings.Repeat("a", 64))); err != nil {
		t.Errorf("a 64 character name is legal: %v", err)
	}
}

func TestReportsBelongToTheirClient(t *testing.T) {
	first, second := emptyClient(t), emptyClient(t)
	if err := first.RegisterReports(dailyRevenue{}); err != nil {
		t.Fatalf("RegisterReports: %v", err)
	}
	if _, err := second.Report("daily-revenue"); err == nil {
		t.Error("a report leaked into another client")
	}
}

func TestReportsAreSafeForConcurrentUse(t *testing.T) {
	client := emptyClient(t)
	done := make(chan struct{})
	go func() {
		defer close(done)
		for i := range 50 {
			_ = client.RegisterReports(named("r" + strings.Repeat("x", i)))
		}
	}()
	for range 50 {
		_, _ = client.Report("r")
	}
	<-done
}

func TestReportNamesAreSorted(t *testing.T) {
	client := clientFor(t, astrolab.Config{Transport: &recordingTransport{}})
	if names := client.ReportNames(); len(names) != 0 {
		t.Fatalf("ReportNames = %v, want none", names)
	}
	if err := client.RegisterReports(named("zulu"), named("alpha")); err != nil {
		t.Fatalf("RegisterReports: %v", err)
	}
	if names := client.ReportNames(); !slices.Equal(names, []string{"alpha", "zulu"}) {
		t.Errorf("ReportNames = %v", names)
	}
}
