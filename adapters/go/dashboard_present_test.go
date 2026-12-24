package astrolab

import (
	"context"
	"encoding/json"
	"math"
	"slices"
	"strings"
	"testing"
	"time"
	_ "time/tzdata" // the clock-change cases must not depend on the machine
)

type scripted struct {
	answer func(spec map[string]any) (map[string]any, error)
	specs  []map[string]any
}

func (s *scripted) Send(_ string, spec map[string]any) (*Response, error) {
	s.specs = append(s.specs, spec)
	result, err := s.answer(spec)
	if err != nil {
		return nil, err
	}
	return &Response{Result: result, Transport: "fake"}, nil
}

// engineAnswer is a result as it arrives: columns are [name, type] pairs, "money" being EGP.
func engineAnswer(columns [][2]string, rows [][]any, meta map[string]any) map[string]any {
	declared := []any{}
	for _, c := range columns {
		column := map[string]any{"name": c[0], "type": c[1]}
		if c[1] == "money" {
			column["currency"], column["scale"] = "EGP", json.Number("2")
		}
		declared = append(declared, column)
	}
	out := []any{}
	for _, row := range rows {
		object := map[string]any{}
		for i, value := range row {
			switch v := value.(type) {
			case int:
				value = json.Number(formatPlain(float64(v)))
			case float64:
				value = json.Number(formatPlain(v))
			}
			object[columns[i][0]] = value
		}
		out = append(out, object)
	}
	full := map[string]any{
		"columns": declared, "rows_scanned": json.Number("0"), "skipped_lines": json.Number("0"), "duration_ms": json.Number("0"),
		"effective_window": map[string]any{"from": "2026-12-01T00:00:00Z", "to": "2026-12-05T00:00:00Z"},
	}
	for key, value := range meta {
		full[key] = value
	}
	return map[string]any{"rows": out, "meta": full}
}

func formatPlain(v float64) string {
	body, _ := json.Marshal(v)
	return string(body)
}

func presentAnswer(t *testing.T, q Query, result map[string]any) *presentation {
	t.Helper()
	client, err := NewClient(Config{Transport: &scripted{answer: func(map[string]any) (map[string]any, error) { return result, nil }}})
	if err != nil {
		t.Fatal(err)
	}
	p := presenter{sources: map[string]Source{"events": {Money: map[string]Money{"amount": {Currency: "EGP", Scale: 2}}}}}
	view, err := p.present(context.Background(), client, q.LastDays(4))
	if err != nil {
		t.Fatal(err)
	}
	return view
}

func values(series series) string {
	body, _ := json.Marshal(series.Values)
	return string(body)
}

func rowTexts(view *presentation, row int) []string {
	var out []string
	for _, cell := range view.Table.Rows[row] {
		out = append(out, cell.Text)
	}
	return out
}

func TestADayWithoutRows(t *testing.T) {
	view := presentAnswer(t, New().Count("orders").Sum("amount", "revenue").Avg("amount", "average").Daily(), engineAnswer(
		[][2]string{{"bucket", "timestamp"}, {"orders", "i64"}, {"revenue", "money"}, {"average", "f64"}},
		[][]any{{"2026-12-01T00:00:00Z", 2, "100050", 50025.0}, {"2026-12-03T00:00:00Z", 1, "500", 500.0}}, nil))

	orders, revenue, average := view.Charts[0].Data, view.Charts[1].Data, view.Charts[2].Data
	if !slices.Equal(orders.X, []string{"1 Dec", "2 Dec", "3 Dec", "4 Dec"}) || values(orders.Series[0]) != "[2,0,1,0]" || orders.Type != "columns" {
		t.Errorf("orders: %v %s %s", orders.X, values(orders.Series[0]), orders.Type)
	}
	if !slices.Equal(revenue.Series[0].Texts, []string{"1,000.50 EGP", "0.00 EGP", "5.00 EGP", "0.00 EGP"}) {
		t.Errorf("revenue: %q", revenue.Series[0].Texts)
	}
	// An average of money is money too, though the engine sends it as a plain number.
	if !slices.Equal(average.Series[0].Texts, []string{"500.25 EGP", "none", "5.00 EGP", "none"}) ||
		values(average.Series[0]) != "[500.25,null,5,null]" || average.Type != "lines" || view.Charts[2].Title != "Average (EGP)" {
		t.Errorf("average: %q %s %s %s", average.Series[0].Texts, values(average.Series[0]), average.Type, view.Charts[2].Title)
	}
	// The table has the rows as they came, not the filled-in ones.
	if len(view.Table.Rows) != 2 || !slices.Equal(rowTexts(view, 0), []string{"Tue 1 Dec 2026", "2", "1,000.50 EGP", "500.25 EGP"}) ||
		!slices.Equal(rowTexts(view, 1), []string{"Thu 3 Dec 2026", "1", "5.00 EGP", "5.00 EGP"}) {
		t.Errorf("table: %+v", view.Table.Rows)
	}
}

func TestTheFiveLargestGroups(t *testing.T) {
	var rows [][]any
	for i, city := range []string{"a", "b", "c", "d", "e", "f"} {
		rows = append(rows, []any{"2026-12-01T00:00:00Z", city, []int{1, 9, 3, 4, 5, 6}[i]})
	}
	chart := presentAnswer(t, New().Count("n").GroupBy("city").Daily(),
		engineAnswer([][2]string{{"bucket", "timestamp"}, {"city", "string"}, {"n", "i64"}}, rows, nil)).Charts[0]

	var names []string
	for _, s := range chart.Data.Series {
		names = append(names, s.Name)
	}
	if !slices.Equal(names, []string{"b", "f", "e", "d", "c"}) || chart.Shown != 5 || chart.Total != 6 || chart.Data.Type != "lines" {
		t.Errorf("%v %d/%d", names, chart.Shown, chart.Total)
	}
}

func TestGroupsWithoutTimeAreBars(t *testing.T) {
	columns := [][2]string{{"city", "string"}, {"revenue", "money"}}
	view := presentAnswer(t, New().Sum("amount", "revenue").GroupBy("city"),
		engineAnswer(columns, [][]any{{"Giza", "100"}, {nil, "400"}, {"Tanta", nil}}, nil))
	var got []string
	for _, b := range view.Charts[0].Bars {
		got = append(got, b.Name+"|"+b.Text+"|"+formatPlain(b.Width))
	}
	if !slices.Equal(got, []string{"none|4.00 EGP|100", "Giza|1.00 EGP|25"}) || view.Table.Total != 3 {
		t.Errorf("%q %d", got, view.Table.Total)
	}

	negative := presentAnswer(t, New().Sum("amount", "refunds").GroupBy("city"),
		engineAnswer([][2]string{{"city", "string"}, {"refunds", "money"}}, [][]any{{"Giza", "-100"}, {"Tanta", "400"}}, nil))
	if len(negative.Charts) != 0 || !slices.Equal(rowTexts(negative, 0), []string{"Giza", "-1.00 EGP"}) {
		t.Errorf("bars for a negative value: %+v", negative.Charts)
	}
}

func TestOneRowIsFigures(t *testing.T) {
	view := presentAnswer(t, New().Count("n"), engineAnswer([][2]string{{"n", "i64"}}, [][]any{{1234567}}, nil))
	if !slices.Equal(view.Figures, []figure{{"N", "1,234,567"}}) {
		t.Errorf("%+v", view.Figures)
	}
}

func TestMoneyIsExact(t *testing.T) {
	// Beyond 2^53: a float would have changed the last digit.
	view := presentAnswer(t, New().Sum("amount", "total"),
		engineAnswer([][2]string{{"total", "money"}}, [][]any{{"9007199254740993"}}, nil))
	if view.Figures[0].Value != "90,071,992,547,409.93 EGP" {
		t.Errorf("%s", view.Figures[0].Value)
	}
}

func TestAFunnelByItsSteps(t *testing.T) {
	columns := [][2]string{{"step", "i64"}, {"event", "string"}, {"identities", "i64"}, {"conversion_from_start", "f64"}, {"conversion_from_previous", "f64"}, {"city", "string"}}
	view := presentAnswer(t, Funnel("signup", "order_paid").Identity("user_id").Within("7 days").GroupBy("city"), engineAnswer(columns, [][]any{
		{1, "signup", 60, 1.0, 1.0, "Giza"}, {2, "order_paid", 10, 1.0 / 6, 1.0 / 6, "Giza"}, {1, "signup", 0, 0.0, 0.0, "Tanta"},
	}, nil))
	if len(view.Funnels) != 2 || view.Funnels[0].Name != "Giza" || view.Funnels[1].Name != "Tanta" {
		t.Fatalf("%+v", view.Funnels)
	}
	step := view.Funnels[0].Steps[1]
	if step.Name != "Order paid" || step.Text != "10" || step.Width != 16.67 || step.FromStart != "16.7%" {
		t.Errorf("%+v", step)
	}
}

func TestRetentionByWhenPeopleStarted(t *testing.T) {
	columns := [][2]string{{"cohort", "timestamp"}, {"offset", "i64"}, {"cohort_size", "i64"}, {"returned", "i64"}, {"rate", "f64"}, {"censored", "bool"}}
	view := presentAnswer(t, Retention("signup").Identity("user_id").Weekly().Days(7, 14), engineAnswer(columns, [][]any{
		{"2026-12-01T00:00:00Z", 7, 10, 5, 0.5, false}, {"2026-12-01T00:00:00Z", 14, 0, 0, nil, true}, {"2026-11-24T00:00:00Z", 7, 20, 0, 0.0, false},
	}, nil))
	if !slices.Equal(view.Offsets, []int64{7, 14}) || view.Cohorts[0].Name != "24 Nov 2026" || view.Cohorts[1].Name != "1 Dec 2026" {
		t.Fatalf("%+v", view.Cohorts)
	}
	if c := view.Cohorts[0].Cells[7]; c.Text != "0%" || c.Level != 0 {
		t.Errorf("zero: %+v", c)
	}
	if c := view.Cohorts[1].Cells[7]; c.Text != "50%" || c.Level != 3 || c.Title != "5 of 10 came back" {
		t.Errorf("half: %+v", c)
	}
	if c := view.Cohorts[1].Cells[14]; c.Text != "not yet" || c.Open {
		t.Errorf("open: %+v", c)
	}
}

func TestAnIncompleteAnswerSaysSo(t *testing.T) {
	view := presentAnswer(t, New().Count("n"), engineAnswer([][2]string{{"n", "i64"}}, [][]any{{1}},
		map[string]any{"truncated": true, "skipped_lines": json.Number("3"), "skipped_null_identity": json.Number("1200")}))
	all := strings.Join(view.Notes, " ")
	if len(view.Notes) != 3 || !strings.Contains(all, "not everything") || !strings.Contains(all, "3 lines") || !strings.Contains(all, "1,200 events") {
		t.Errorf("%q", view.Notes)
	}
}

func TestAClockChangeNeitherLosesNorDoublesABucket(t *testing.T) {
	// Cairo sets its clocks forward at midnight on 24 April 2026 and back at midnight on 30 October.
	cairo, err := time.LoadLocation("Africa/Cairo")
	if err != nil {
		t.Fatal(err)
	}
	for name, c := range map[string]struct {
		bucket, row, from, to string
		count                 int
	}{
		"days, forward": {"day", "2026-04-22T00:00:00+02:00", "2026-04-21T22:00:00Z", "2026-04-26T21:00:00Z", 5},
		"days, back":    {"day", "2026-11-01T00:00:00+02:00", "2026-10-28T21:00:00Z", "2026-11-01T22:00:00Z", 4},
		"hours, back":   {"hour", "2026-10-29T20:00:00+03:00", "2026-10-29T17:00:00Z", "2026-10-30T01:00:00Z", 8},
	} {
		points := timeline([]string{c.row}, c.bucket, cairo, &Window{c.from, c.to})
		unique := map[int64]bool{}
		labels := map[string]bool{}
		for _, at := range points {
			unique[at.Unix()] = true
			labels[at.Format("2 Jan")] = true
		}
		if len(points) != c.count || len(unique) != c.count {
			t.Errorf("%s: %d points, %d unique, want %d: %v", name, len(points), len(unique), c.count, points)
		}
		if c.bucket == "day" && len(labels) != c.count {
			t.Errorf("%s: a day is named twice: %v", name, points)
		}
	}
	// The day that has no midnight keeps its name and its place: the engine's row is found.
	points := timeline([]string{"2026-04-22T00:00:00+02:00", "2026-04-24T01:00:00+03:00"}, "day", cairo,
		&Window{"2026-04-21T22:00:00Z", "2026-04-25T21:00:00Z"})
	if len(points) != 4 || points[2].Format("2 Jan 15:04") != "24 Apr 01:00" {
		t.Errorf("skipped midnight: %v", points)
	}
}

func TestAWindowThatCannotBeFilledKeepsTheRows(t *testing.T) {
	window := &Window{"2026-01-01T00:00:00Z", "2026-12-01T00:00:00Z"}
	if got := timeline([]string{"2026-05-01T00:00:00Z"}, "minute", time.UTC, window); len(got) != 1 {
		t.Errorf("too many points: %d", len(got))
	}
	if got := timeline([]string{"2026-05-01T00:00:00Z", "2026-05-01T07:00:00Z"}, "day", time.UTC, window); len(got) != 2 {
		t.Errorf("a row without a place: %d", len(got))
	}
	if got := timeline(nil, "day", time.UTC, window); len(got) != 0 {
		t.Errorf("no rows: %d", len(got))
	}
	if got := onCalendar(time.Date(2026, 1, 31, 0, 0, 0, 0, time.UTC), 1, 0); got.Day() != 28 || got.Month() != 2 {
		t.Errorf("31 January and a month: %v", got)
	}
}

func TestNumbersAsPeopleReadThem(t *testing.T) {
	for got, want := range map[string]string{
		formatMoney(int64(-4507500), "EGP", 2):      "-45,075.00 EGP",
		formatMoney(int64(1500), "JPY", 0):          "1,500 JPY",
		formatMoney(int64(math.MaxInt64), "EGP", 2): "92,233,720,368,547,758.07 EGP",
		formatMoney(int64(math.MinInt64), "EGP", 2): "-92,233,720,368,547,758.08 EGP",
		formatMoney(int64(5), "EGP", 2):             "0.05 EGP",
		formatFloat(0.5):                            "0.5",
		formatFloat(1200.0):                         "1,200",
		formatFloat(0.0625):                         "0.063",
		formatInt(100):                              "100",
		formatInt(-1234):                            "-1,234",
		formatPercent(0.3333):                       "33.3%",
		formatPercent(1):                            "100%",
		label("signup_completed"):                   "Signup completed",
		label("daily-revenue"):                      "Daily revenue",
	} {
		if got != want {
			t.Errorf("got %q, want %q", got, want)
		}
	}
	now := time.Date(2026, 12, 4, 10, 0, 0, 0, time.UTC)
	for before, want := range map[time.Duration]string{
		0: "1 second ago", time.Second: "1 second ago", 59 * time.Second: "59 seconds ago", time.Minute: "1 minute ago",
		2 * time.Hour: "2 hours ago", 26 * time.Hour: "1 day ago", 15 * 24 * time.Hour: "2 weeks ago", 400 * 24 * time.Hour: "1 year ago",
	} {
		if got := ago(now.Add(-before), now); got != want {
			t.Errorf("%v: %q, want %q", before, got, want)
		}
	}
}

func TestASkippedMidnightIsTheSameDay(t *testing.T) {
	// Havana goes from 00:00 to 01:00 on 8 March 2026. West of Greenwich, Go's own answer for
	// the missing midnight is 23:00 the day before.
	havana, err := time.LoadLocation("America/Havana")
	if err != nil {
		t.Fatal(err)
	}
	got := onCalendar(time.Date(2026, 3, 7, 0, 0, 0, 0, havana), 0, 1)
	if got.Format("2 Jan 15:04") != "8 Mar 01:00" {
		t.Errorf("%v", got)
	}
}
