package astrolab

import (
	"cmp"
	"errors"
	"net/http"
	"net/url"
	"slices"
	"strings"
	"time"

	"go.laravel.com/web"
)

// timeRange is one of the ranges the pages offer.
type timeRange struct{ key, label string }

var timeRanges = []timeRange{{"24h", "Last 24 hours"}, {"7d", "Last 7 days"}, {"30d", "Last 30 days"}, {"90d", "Last 90 days"}}

var rangeDays = map[string]int{"24h": 1, "7d": 7, "30d": 30, "90d": 90}

// rangeFrom reads a range. Anything that is not one of them is the default: a range is not worth
// an error page.
func rangeFrom(key string) timeRange {
	if i := slices.IndexFunc(timeRanges, func(r timeRange) bool { return r.key == key }); i >= 0 {
		return timeRanges[i]
	}
	return timeRanges[1]
}

func (r timeRange) apply(q Query) Query {
	if r.key == "24h" {
		return q.LastHours(24)
	}
	return q.LastDays(rangeDays[r.key])
}

// bucket is the step that gives a readable number of columns.
func (r timeRange) bucket() string {
	if r.key == "24h" {
		return "hour"
	}
	return "day"
}

type rangeLink struct {
	Key, Label, Href string
	Current          bool
}

// ranges are the links that change the range and keep the rest of the question.
func ranges(current timeRange, keep url.Values) []rangeLink {
	var links []rangeLink
	for _, r := range timeRanges {
		values := url.Values{"range": {r.key}}
		for name, value := range keep {
			values[name] = value
		}
		// The range first, as in the PHP pages.
		href := query(url.Values{"range": {r.key}})
		if len(keep) > 0 {
			href += "&" + strings.TrimPrefix(query(keep), "?")
		}
		links = append(links, rangeLink{Key: r.key, Label: r.label, Href: href, Current: r == current})
	}
	return links
}

// A panel is one part of a page. Each asks on its own, so one that fails says so and the others
// still show.
type panel struct {
	Status                    string // ok, empty or error
	Title, Hint, Code, Detail string
	Data                      any
}

// panelOf builds a panel; nil data means there is nothing to show.
func panelOf[T any](d *dashboard, build func() (*T, error)) panel {
	data, err := build()
	switch {
	case err != nil:
		code := panelCode(err)
		title, hint := explain(code)
		failed := panel{Status: "error", Title: title, Hint: hint, Code: code}
		// A message may name paths: only where the application shows its errors anyway.
		if d.debug {
			failed.Detail = err.Error()
		}
		return failed
	case data == nil:
		return panel{Status: "empty"}
	}
	return panel{Status: "ok", Data: data}
}

func panelCode(err error) string {
	var (
		engine      *EngineError
		unavailable *UnavailableError
		large       *ResultTooLargeError
		spec        *SpecError
		report      *ReportError
		decode      *ResultDecodeError
	)
	switch {
	case errors.As(err, &engine):
		return engine.Code
	case errors.As(err, &unavailable):
		return CodeEngineUnavailable
	case errors.As(err, &large):
		return CodeResultTooLarge
	case errors.As(err, &spec):
		return spec.Code
	case errors.As(err, &report):
		return report.Code
	case errors.As(err, &decode):
		return "result_decode_error"
	}
	return "protocol_error"
}

func explain(code string) (string, string) {
	switch code {
	case CodeEngineUnavailable:
		return "The engine did not answer", "Run laravel astrolab:doctor. It names what is missing."
	case CodeIOError, CodePathRefused:
		return "The engine cannot read this data", "Check that the directory in the package's settings exists and that the application may read it."
	case CodeSourceUnknown:
		return "The engine does not know this source", "Run laravel astrolab:install --force after a change to the package's settings."
	case CodeTimeout:
		return "This took too long", `Choose a shorter range, run laravel astrolab:compact, or raise Limits["timeout_ms"].`
	case CodeLimitExceeded, CodeResultTooLarge:
		return "There is too much data for this", "Choose a shorter range, or raise the limit in the package's settings."
	case CodeFirstSeenUnavailable:
		return "Retention needs compacted data", "Run laravel astrolab:compact, then open this page again."
	case CodeNewerEngineRequired:
		return "This needs a newer engine", "Update the engine binary, and restart laravel astrolab:daemon if it runs. laravel astrolab:doctor shows the version in use."
	case CodeFieldNotAllowed:
		return "This source does not let that field out", "Its Queryable list in the package's settings leaves it out. Clear that filter."
	case CodeTooBusy:
		return "The engine is busy", "Wait a moment and reload."
	}
	return "The engine refused this", "Check the query in the report. The code below says why."
}

// ---- overview ---------------------------------------------------------------------------------

const newestEvents = 10

type overviewPage struct {
	page
	Event, Timezone, Bucket, Since string
	Ranges                         []rangeLink
	AllHref                        string
	Totals, Activity               panel
	Common, Newest                 panel
	Begin                          bool
}

type totals struct{ Events, Users string }

type barList struct{ Bars []bar }

type newestList struct{ Events []newestEvent }

type newestEvent struct {
	Event, Ago, At string
	Count          int64
}

func (d *dashboard) overview(r *web.Request) *web.Response {
	values := r.URL.Query()
	event := values.Get("event")
	// The names track() accepts. Anything else cannot be an event.
	if values.Has("event") && !identifier.MatchString(event) {
		return web.Abort(http.StatusNotFound)
	}
	chosen := rangeFrom(values.Get("range"))
	keep := url.Values{}
	if event != "" {
		keep.Set("event", event)
	}
	events := func() Query {
		q := New().Timezone(d.zone.String())
		if event != "" {
			q = q.Events(event)
		}
		return q
	}

	data := overviewPage{
		page: d.page("Overview", "Overview"), Event: event, Timezone: d.zone.String(), Bucket: chosen.bucket(),
		Since: strings.ToLower(chosen.label), Ranges: ranges(chosen, keep), AllHref: query(url.Values{"range": {chosen.key}}),
	}
	data.Live = true
	data.Totals = panelOf(d, func() (*totals, error) {
		result, err := d.quiet.Get(r, chosen.apply(events().Count("events").CountDistinct("user_id", "users")))
		if err != nil || len(result.Rows) == 0 {
			return nil, err
		}
		count, _ := result.Rows[0]["events"].(int64)
		users, _ := result.Rows[0]["users"].(int64)
		if count == 0 {
			return nil, nil
		}
		return &totals{formatInt(count), formatInt(users)}, nil
	})
	data.Activity = panelOf(d, func() (*presentation, error) {
		return presenter{sources: d.settings.Sources}.present(r, d.quiet, chosen.apply(events().Count("events").Bucket(chosen.bucket())))
	})
	data.Common = panelOf(d, func() (*barList, error) {
		return d.common(r, chosen, events())
	})
	data.Newest = panelOf(d, func() (*newestList, error) {
		return d.newest(r, chosen, events, time.Now().UTC())
	})
	data.Begin = data.Totals.Status == "empty" && data.Newest.Status == "empty" && event == ""
	return web.View("astrolab::overview", data)
}

func (d *dashboard) common(r *web.Request, chosen timeRange, events Query) (*barList, error) {
	result, err := d.quiet.Get(r, chosen.apply(events.Count("events").Max("ts", "last").GroupBy("event").
		OrderBy("events", "desc").OrderBy("event", "asc").Limit(10)))
	if err != nil || len(result.Rows) == 0 {
		return nil, err
	}
	now := time.Now()
	var bars []bar
	for _, row := range result.Rows {
		count, _ := row["events"].(int64)
		name := text(row["event"])
		one := bar{
			Name: name, Value: float64(count), Text: formatInt(count),
			Href: query(url.Values{"range": {chosen.key}}) + "&event=" + url.QueryEscape(name),
		}
		if last, ok := parseInstant(text(row["last"])); ok {
			one.Last = ago(last, now)
		}
		bars = append(bars, one)
	}
	return &barList{widths(bars)}, nil
}

// newest asks for the latest events. A "last" window ends at the last whole minute; this one ends
// now, so an event shows at once. The shortest window that fills the list is used: a long one over
// a busy store is slow.
func (d *dashboard) newest(r *web.Request, chosen timeRange, events func() Query, now time.Time) (*newestList, error) {
	var rows []Row
	for _, from := range []time.Time{now.Add(-10 * time.Minute), now.AddDate(0, 0, -1), now.AddDate(0, 0, -rangeDays[chosen.key])} {
		result, err := d.quiet.Get(r, events().Count("n").GroupBy("ts").GroupBy("event").
			OrderBy("ts", "desc").OrderBy("event", "asc").Limit(newestEvents).BetweenTime(from, now.Add(time.Second)))
		if err != nil {
			// Too many events in the longer window: the shorter one's answer is the newest anyway.
			code := panelCode(err)
			if (code == CodeLimitExceeded || code == CodeTimeout) && len(rows) > 0 {
				break
			}
			return nil, err
		}
		rows = result.Rows
		var found int64
		for _, row := range rows {
			n, _ := row["n"].(int64)
			found += n
		}
		if found >= newestEvents {
			break
		}
	}
	if len(rows) == 0 {
		return nil, nil
	}
	list := &newestList{}
	for _, row := range rows {
		count, _ := row["n"].(int64)
		event := newestEvent{Event: text(row["event"]), Count: count, At: formatTime(text(row["ts"]), d.zone, layoutSecond)}
		if at, ok := parseInstant(text(row["ts"])); ok {
			event.Ago = ago(at, now)
		}
		list.Events = append(list.Events, event)
	}
	return list, nil
}

// ---- reports ----------------------------------------------------------------------------------

type reportsPage struct {
	page
	Reports panel
	Empty   bool
}

type reportList struct{ Reports []reportLink }

type reportLink struct{ Label, Type, Href string }

func (d *dashboard) reports(*web.Request) *web.Response {
	data := reportsPage{page: d.page("Reports", "Reports")}
	data.Reports = panelOf(d, func() (*reportList, error) {
		list := &reportList{}
		for _, name := range d.client.ReportNames() {
			list.Reports = append(list.Reports, reportLink{label(name), d.client.reportType(name), d.url("/reports/" + name)})
		}
		if len(list.Reports) == 0 {
			return nil, nil
		}
		return list, nil
	})
	data.Empty = data.Reports.Status == "empty"
	return web.View("astrolab::reports", data)
}

type reportPage struct {
	page
	Heading, Back, Timezone string
	Ranges                  []rangeLink
	Panel                   panel
}

func (d *dashboard) report(r *web.Request) *web.Response {
	name := r.PathValue("report")
	chosen := rangeFrom(r.URL.Query().Get("range"))
	q, err := d.client.Report(name)
	if err != nil {
		return web.Abort(http.StatusNotFound)
	}
	heading := cmp.Or(label(name), name)
	data := reportPage{page: d.page(heading, "Reports"), Heading: heading, Back: d.url("/reports"), Ranges: ranges(chosen, nil)}
	data.Panel = panelOf(d, func() (*presentation, error) {
		view, err := presenter{sources: d.settings.Sources}.present(r, d.quiet, chosen.apply(q))
		if view != nil {
			data.Timezone, view.Open = view.Timezone, true
		}
		return view, err
	})
	return web.View("astrolab::report", data)
}
