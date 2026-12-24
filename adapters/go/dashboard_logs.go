package astrolab

import (
	"cmp"
	"encoding/json"
	"errors"
	"maps"
	"net/http"
	"net/url"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"go.laravel.com/web"
)

// The log pages (docs/log-entries.md). The engine reads, filters and masks; nothing here opens a
// log file, and nothing here makes HTML: the views escape all of it.

const (
	logPageSize = 50
	// maxCursor is the engine's own ceiling: a cursor names a place in every file it has open.
	maxCursor = 16 * 1024
)

var (
	logLevels   = []string{"debug", "info", "notice", "warning", "error", "critical", "alert", "emergency"}
	logStatuses = []string{"2xx", "3xx", "4xx", "5xx"}

	levelName   = regexp.MustCompile(`^[A-Za-z0-9_-]{1,32}$`)
	slowSeconds = regexp.MustCompile(`^\d{1,6}(\.\d{1,3})?$`)
	atSeconds   = regexp.MustCompile(`^\d{1,11}$`)
	// frameworkLine is a line of a stack trace that is not the application's own.
	frameworkLine = regexp.MustCompile(`[/\\]vendor[/\\]|[/\\]pkg[/\\]mod[/\\]|\{main\}|\[internal function\]`)
)

// levelSlots is the colour of each level in the chart, the most severe first. Other spellings
// share one.
var levelSlots = []slotName{
	{"emergency", "severe"}, {"panic", "severe"}, {"fatal", "severe"}, {"alert", "severe"}, {"critical", "severe"},
	{"error", "error"}, {"err", "error"},
	{"warning", "warning"}, {"warn", "warning"},
	{"notice", "notice"}, {"info", "info"}, {"debug", "debug"}, {"trace", "debug"},
}

// logFilter is what the query string of a log page asks for. A bad value is left out, so a page
// never fails because of its address.
type logFilter struct {
	chosen          timeRange
	from, to        string
	fromAt, untilAt time.Time
	levels          []string
	status, path    string
	slow, search    string
	grouped         bool
	cursor          string
	at              int64 // when the first page of an "Older" chain was asked
}

func readLogFilter(values url.Values, nginx bool, now time.Time) logFilter {
	read := func(name string, limit int) string {
		value := values.Get(name)
		if len(value) > limit || !utf8.ValidString(value) {
			return ""
		}
		return value
	}
	f := logFilter{chosen: rangeFrom(values.Get("range")), search: read("q", 200), cursor: read("cursor", maxCursor)}
	f.grouped = values.Get("view") == "groups"

	// Both or neither: they are one column of the chart.
	from, to := read("from", 40), read("to", 40)
	start, startOK := parseInstant(from)
	end, endOK := parseInstant(to)
	if startOK && endOK && start.Before(end) {
		f.from, f.to, f.fromAt, f.untilAt = from, to, start, end
	}

	if nginx {
		if status := values.Get("status"); slices.Contains(logStatuses, status) {
			f.status = status
		}
		f.path = read("path", 512)
		if slow := read("slow", 12); slowSeconds.MatchString(slow) {
			f.slow = slow
		}
	} else {
		// level, level[] and level[0], as PHP reads them.
		for _, name := range slices.Sorted(maps.Keys(values)) {
			index, list := strings.CutPrefix(name, "level[")
			list = list && strings.HasSuffix(index, "]") && strings.Count(index, "]") == 1 && !strings.Contains(index, "[")
			if name != "level" && !list {
				continue
			}
			for _, level := range values[name] {
				if !levelName.MatchString(level) {
					continue
				}
				if level = strings.ToLower(level); !slices.Contains(f.levels, level) && len(f.levels) < 16 {
					f.levels = append(f.levels, level)
				}
			}
		}
	}

	if at := values.Get("at"); atSeconds.MatchString(at) {
		if n, err := strconv.ParseInt(at, 10, 64); err == nil && n > 0 && n <= now.Unix() {
			f.at = n
		}
	}
	return f
}

// narrows is true when something besides the range narrows the list.
func (f logFilter) narrows() bool {
	return f.from != "" || len(f.levels) > 0 || f.status != "" || f.path != "" || f.slow != "" || f.search != ""
}

// request is the question. timed is false where the source does not let its time out: the engine
// would refuse one that names a time.
func (f logFilter) request(source string, timed bool, now time.Time) EntriesRequest {
	q := EntriesRequest{Source: source, Levels: f.levels, Path: f.path, Search: f.search, Limit: logPageSize, Cursor: f.cursor}
	switch {
	case !timed:
	case f.from != "":
		q.From, q.To = f.fromAt, f.untilAt
	default:
		// The engine takes instants only. The older pages of one list keep the first page's
		// start, so that they ask the same question the cursor came from.
		if f.at != 0 {
			now = time.Unix(f.at, 0)
		}
		q.From = now.UTC().Add(-time.Duration(rangeDays[f.chosen.key]) * 24 * time.Hour)
	}
	if f.status != "" {
		q.StatusMin = int(f.status[0]-'0') * 100
		q.StatusMax = q.StatusMin + 99
	}
	q.MinSeconds, _ = strconv.ParseFloat(f.slow, 64)
	return q
}

// pairs is a query string in the order it was built.
type pairs []struct{ name, value string }

func (p *pairs) add(name, value string) {
	if value != "" {
		*p = append(*p, struct{ name, value string }{name, value})
	}
}

// params asks for the same again, the place in the list aside, without the names in drop.
func (f logFilter) params(drop ...string) pairs {
	var p pairs
	add := func(name, value string) {
		if !slices.Contains(drop, name) {
			p.add(name, value)
		}
	}
	add("range", f.chosen.key)
	add("from", f.from)
	add("to", f.to)
	for _, level := range f.levels {
		add("level[]", level)
	}
	add("status", f.status)
	add("path", f.path)
	add("slow", f.slow)
	add("q", f.search)
	if f.grouped {
		add("view", "groups")
	}
	return p
}

// older is the same, at a place in the list.
func (f logFilter) older(cursor string, now time.Time) pairs {
	p := f.params()
	p.add("cursor", cursor)
	if f.from == "" {
		p.add("at", strconv.FormatInt(cmp.Or(f.at, now.Unix()), 10))
	}
	return p
}

// here is where this page is, for the way back from an entry.
func (f logFilter) here(now time.Time) pairs {
	if f.cursor == "" {
		return f.params()
	}
	return f.older(f.cursor, now)
}

func (p pairs) String() string {
	if len(p) == 0 {
		return ""
	}
	parts := make([]string, len(p))
	for i, pair := range p {
		parts[i] = url.Values{pair.name: {pair.value}}.Encode()
	}
	return "?" + strings.ReplaceAll(strings.Join(parts, "&"), "+", "%20")
}

// logSources are the configured log sources.
func (d *dashboard) logSources() []string {
	var names []string
	for name, source := range d.settings.Sources {
		if source.Kind == "logs" {
			names = append(names, name)
		}
	}
	slices.Sort(names)
	return names
}

func (d *dashboard) nginx(source string) bool {
	return strings.HasPrefix(d.settings.Sources[source].Parser, "nginx")
}

// timed is whether a question may name a time: a Queryable list can leave the time out.
func (d *dashboard) timed(source string) bool {
	queryable := d.settings.Sources[source].Queryable
	field := "ts"
	if d.nginx(source) {
		field = "time_local"
	}
	return len(queryable) == 0 || slices.Contains(queryable, field)
}

// logURL is the page of a source, or with id of one of its entries.
func (d *dashboard) logURL(source, id string, query pairs) string {
	path := "/logs/" + url.PathEscape(source)
	if id != "" {
		path += "/" + url.PathEscape(id)
	}
	return d.url(path) + query.String()
}

// ---- the list ---------------------------------------------------------------------------------

type logsPage struct {
	page
	Source, Timezone, ChartTitle string
	Nginx, Grouped, Narrows      bool
	Action, Clear                string
	Path, Slow, Search           string
	Chip, ChipHref               string
	EntriesHref, GroupHref       string
	Ranges                       []rangeLink
	Tabs                         []logTab
	Hidden                       []hiddenField
	Statuses, Levels             []logOption
	Chart, List                  panel
	Slowest                      *panel
	Rows                         []logRow
}

type logTab struct {
	Label, Href string
	Current     bool
}

type logOption struct {
	Name     string
	Selected bool
}

type hiddenField struct{ Name, Value string }

type logRow struct {
	URL, Time, Full, Level, Tone, Text, Details string
	More                                        bool
	Count, Times, First                         string
}

type logList struct {
	Rows                []logRow
	Older               string
	Complete            bool
	Reached, Unreadable string
}

func (d *dashboard) logs(r *web.Request) *web.Response {
	sources := d.logSources()
	source := r.PathValue("source")
	if source != "" && !slices.Contains(sources, source) {
		return web.Abort(http.StatusNotFound)
	}
	data := logsPage{page: d.page("Logs", "Logs"), Timezone: d.zone.String()}
	if source == "" {
		if len(sources) == 0 {
			return web.View("astrolab::logs", data)
		}
		source = sources[0]
	}
	nginx := d.nginx(source)
	now := time.Now()
	f := readLogFilter(r.URL.Query(), nginx, now)

	data.Source, data.Nginx, data.Grouped, data.Action = source, nginx, f.grouped, d.logURL(source, "", nil)
	data.Path, data.Slow, data.Search, data.Narrows = f.path, f.slow, f.search, f.narrows()
	// A range replaces the column of the chart, and keeps the rest.
	for _, link := range timeRanges {
		query := append(pairs{{"range", link.key}}, f.params("range", "from", "to")...)
		data.Ranges = append(data.Ranges, rangeLink{Key: link.key, Label: link.label, Href: query.String(), Current: link == f.chosen})
	}
	plain := pairs{{"range", f.chosen.key}}
	if f.grouped {
		plain.add("view", "groups")
	}
	if len(sources) > 1 {
		for _, name := range sources {
			data.Tabs = append(data.Tabs, logTab{label(name), d.logURL(name, "", plain), name == source})
		}
	}
	data.Clear = d.logURL(source, "", plain)
	data.Hidden = []hiddenField{{"range", f.chosen.key}}
	for _, field := range f.params() {
		if field.name == "from" || field.name == "to" || field.name == "view" {
			data.Hidden = append(data.Hidden, hiddenField{field.name, field.value})
		}
	}
	if nginx {
		for _, status := range logStatuses {
			data.Statuses = append(data.Statuses, logOption{status, f.status == status})
		}
	} else {
		levels := slices.Clone(logLevels)
		for _, level := range f.levels {
			if !slices.Contains(levels, level) {
				levels = append(levels, level)
			}
		}
		for _, level := range levels {
			data.Levels = append(data.Levels, logOption{level, slices.Contains(f.levels, level)})
		}
	}
	if f.from != "" {
		data.Chip = formatTime(f.from, d.zone, "2 Jan, 15:04") + " to " + formatTime(f.to, d.zone, "2 Jan, 15:04")
		data.ChipHref = d.logURL(source, "", f.params("from", "to"))
	}
	data.EntriesHref = d.logURL(source, "", f.params("view"))
	data.GroupHref = d.logURL(source, "", append(pairs{{"view", "groups"}}, f.params("view")...))
	// Only the newest page changes by itself.
	data.Live = f.cursor == "" && !f.grouped

	data.ChartTitle = "Entries by level"
	if nginx {
		data.ChartTitle = "Requests"
	}
	data.Chart = panelOf(d, func() (*presentation, error) { return d.logChart(r, source, f) })
	if nginx {
		slowest := panelOf(d, func() (*presentation, error) {
			return d.presentLogs(r, f.chosen, OnLogs(source).SlowestEndpoints(10))
		})
		data.Slowest = &slowest
	}
	data.List = panelOf(d, func() (*logList, error) { return d.logList(r, source, f, now) })
	if list, ok := data.List.Data.(*logList); ok {
		data.Rows = list.Rows
	}
	return web.View("astrolab::logs", data)
}

func (d *dashboard) presentLogs(r *web.Request, chosen timeRange, q Query, slots ...slotName) (*presentation, error) {
	return presenter{d.settings.Sources, slots}.present(r, d.quiet, chosen.apply(q.Timezone(d.zone.String())))
}

// logChart is the chart over the whole range: of the filters only time applies, and each column,
// and its row in the table, leads to that time.
func (d *dashboard) logChart(r *web.Request, source string, f logFilter) (*presentation, error) {
	q, slots := OnLogs(source), []slotName(nil)
	if d.nginx(source) {
		q = q.Count("requests").Bucket(f.chosen.bucket())
	} else {
		q, slots = q.Count("entries").GroupBy("level").Bucket(f.chosen.bucket()), levelSlots
	}
	view, err := d.presentLogs(r, f.chosen, q, slots...)
	if view == nil {
		return nil, err
	}
	link := func(start string) string {
		from, ok := parseInstant(start)
		if !ok {
			return ""
		}
		from = from.In(d.zone)
		to := bucketStep(from, f.chosen.bucket(), 1)
		query := pairs{{"from", from.UTC().Format(time.RFC3339)}, {"to", to.UTC().Format(time.RFC3339)}}
		return d.logURL(source, "", append(query, f.params("from", "to")...))
	}
	for _, chart := range view.Charts {
		if chart.Data == nil {
			continue // bars, not columns of time
		}
		for _, start := range chart.Starts {
			chart.Data.Links = append(chart.Data.Links, link(start))
		}
		chart.Data.Height = 160
	}
	for _, start := range view.Table.Starts {
		view.Table.Links = append(view.Table.Links, link(start))
	}
	return view, nil
}

// logList is the list, or the groups of what repeats.
func (d *dashboard) logList(r *web.Request, source string, f logFilter, now time.Time) (*logList, error) {
	q := f.request(source, d.timed(source), now)
	if f.grouped {
		q.Mode, q.Cursor = EntriesGroups, "" // a cursor belongs to a list
	}
	answer, err := d.quiet.Entries(r, q)
	// A cursor from an old or edited address: the newest page instead.
	var engine *EngineError
	if q.Cursor != "" && errors.As(err, &engine) && engine.Code == CodeSpecInvalid {
		f.cursor, f.at = "", 0
		answer, err = d.quiet.Entries(r, f.request(source, d.timed(source), now))
	}
	if err != nil {
		return nil, err
	}

	list := &logList{Complete: answer.Complete}
	list.Reached = d.logTime(answer.Reached, "2 Jan, 15:04:05")
	if answer.UnreadableLines > 0 {
		list.Unreadable = formatInt(answer.UnreadableLines)
	}
	if f.grouped {
		for _, group := range answer.Groups {
			count := integerOf(group["count"])
			entry := maps.Clone(group)
			entry["ts"] = group["last"]
			row := d.logRow(entry, source, f, now)
			row.Count, row.Times = formatInt(count), "times"
			if count == 1 {
				row.Times = "time"
			}
			row.First = d.logTime(group["first"], "2 Jan, 15:04:05")
			list.Rows = append(list.Rows, row)
		}
		return list, nil
	}
	for _, entry := range answer.Entries {
		list.Rows = append(list.Rows, d.logRow(entry, source, f, now))
	}
	if answer.Next != "" {
		list.Older = d.logURL(source, "", f.older(answer.Next, now))
	}
	return list, nil
}

// Every member of an entry may be absent: a source's Queryable leaves fields out.

// entryText writes a member that is one value; anything else is empty.
func entryText(value any) string {
	switch v := value.(type) {
	case string:
		return v
	case json.Number:
		return v.String()
	case bool:
		return strconv.FormatBool(v)
	}
	return ""
}

func integerOf(value any) int64 {
	n, _ := strconv.ParseInt(entryText(value), 10, 64)
	return n
}

func (d *dashboard) logTime(instant any, layout string) string {
	value, _ := instant.(string)
	if value == "" {
		return ""
	}
	return formatTime(value, d.zone, layout)
}

// levelOf is what stands where a level does: an access log's status.
func levelOf(entry map[string]any) string {
	return cmp.Or(entryText(entry["level"]), entryText(entry["status"]))
}

func toneOf(entry map[string]any) string {
	if entry["status"] != nil {
		switch status := integerOf(entry["status"]); {
		case status >= 500:
			return "bad"
		case status >= 400:
			return "warn"
		}
		return ""
	}
	switch strings.ToLower(levelOf(entry)) {
	case "error", "critical", "alert", "emergency":
		return "bad"
	case "warning":
		return "warn"
	}
	return ""
}

func textOf(entry map[string]any) string {
	if entry["message"] != nil {
		return entryText(entry["message"])
	}
	return strings.TrimSpace(entryText(entry["method"]) + " " + cmp.Or(entryText(entry["path"]), entryText(entry["endpoint"])))
}

func (d *dashboard) logRow(entry map[string]any, source string, f logFilter, now time.Time) logRow {
	var details []string
	if seconds, err := strconv.ParseFloat(entryText(entry["seconds"]), 64); err == nil {
		details = append(details, formatFloat(seconds)+" s")
	}
	if ip := entryText(entry["ip"]); ip != "" {
		details = append(details, ip)
	}
	more, _ := entry["truncated"].(bool)
	row := logRow{
		Time: d.logTime(entry["ts"], "2 Jan, 15:04:05"), Full: d.logTime(entry["ts"], "Mon 2 Jan 2006, 15:04:05"),
		Level: levelOf(entry), Tone: toneOf(entry), Text: textOf(entry), Details: strings.Join(details, " · "), More: more,
	}
	if id := entryText(entry["id"]); id != "" {
		row.URL = d.logURL(source, id, f.here(now))
	}
	return row
}

// ---- one entry --------------------------------------------------------------------------------

type entryPage struct {
	page
	Back, BackLabel, Timezone string
	Nginx                     bool
	Entry                     panel
}

type entryView struct {
	Time, Level, Tone, Message, Channel, Context string
	Fields                                       []figure
	Exception                                    *exceptionView
	Trace                                        []traceRun
}

type exceptionView struct{ Class, Message, Where string }

type traceRun struct {
	Vendor bool
	Lines  []string
}

var accessFields = []struct{ key, label string }{
	{"method", "Method"}, {"target", "Target"}, {"path", "Path"}, {"endpoint", "Endpoint"}, {"protocol", "Protocol"},
	{"status", "Status"}, {"bytes", "Bytes"}, {"seconds", "Seconds"}, {"ip", "Address"}, {"user", "User"},
	{"referer", "Referrer"}, {"user_agent", "User agent"},
}

func (d *dashboard) entry(r *web.Request) *web.Response {
	source, id := r.PathValue("source"), r.PathValue("id")
	if !slices.Contains(d.logSources(), source) {
		return web.Abort(http.StatusNotFound)
	}
	nginx := d.nginx(source)
	back := d.logURL(source, "", nil)
	if r.URL.RawQuery != "" {
		back += "?" + r.URL.RawQuery
	}
	data := entryPage{page: d.page("Log entry", "Logs"), Back: back, BackLabel: label(source), Timezone: d.zone.String(), Nginx: nginx}
	data.Entry = panelOf(d, func() (*entryView, error) {
		if id == "" || len(id) > 1024 || !utf8.ValidString(id) {
			return nil, nil
		}
		answer, err := d.quiet.Entries(r, EntriesRequest{Source: source, Mode: EntriesOne, ID: id})
		var engine *EngineError
		if errors.As(err, &engine) && engine.Code == CodeSpecInvalid {
			return nil, nil // the engine never made this id
		}
		if err != nil || len(answer.Entries) == 0 {
			return nil, err
		}
		return d.entryView(answer.Entries[0], nginx), nil
	})
	response := web.View("astrolab::log", data)
	if data.Entry.Status == "empty" {
		response = response.WithStatus(http.StatusNotFound)
	}
	return response
}

func (d *dashboard) entryView(entry map[string]any, nginx bool) *entryView {
	view := &entryView{
		Time: d.logTime(entry["ts"], "Mon 2 Jan 2006, 15:04:05"), Level: levelOf(entry), Tone: toneOf(entry), Message: textOf(entry),
	}
	if nginx {
		for _, field := range accessFields {
			if value := entryText(entry[field.key]); value != "" {
				view.Fields = append(view.Fields, figure{field.label, value})
			}
		}
		return view
	}
	view.Channel = entryText(entry["channel"])
	if exception, ok := entry["exception"].(map[string]any); ok {
		part := func(key string) string { return entryText(exception[key]) }
		if part("class")+part("message")+part("file")+part("line") != "" {
			where := part("file")
			if where != "" && part("line") != "" {
				where += ":" + part("line")
			}
			view.Exception = &exceptionView{cmp.Or(part("class"), "Exception"), part("message"), where}
		}
	}
	view.Context = prettyJSON(entry["context"])
	lines, _ := entry["trace"].([]any)
	for _, item := range lines {
		line := entryText(item)
		if line == "" {
			continue
		}
		vendor := frameworkLine.MatchString(line)
		if n := len(view.Trace); n == 0 || view.Trace[n-1].Vendor != vendor {
			view.Trace = append(view.Trace, traceRun{Vendor: vendor})
		}
		run := &view.Trace[len(view.Trace)-1]
		run.Lines = append(run.Lines, line)
	}
	return view
}

// prettyJSON writes a context to read. Nothing to show is empty.
func prettyJSON(value any) string {
	switch v := value.(type) {
	case nil:
		return ""
	case map[string]any:
		if len(v) == 0 {
			return ""
		}
	case []any:
		if len(v) == 0 {
			return ""
		}
	}
	var out strings.Builder
	encoder := json.NewEncoder(&out)
	encoder.SetEscapeHTML(false)
	encoder.SetIndent("", "    ")
	if encoder.Encode(value) != nil {
		return ""
	}
	return strings.TrimSuffix(out.String(), "\n")
}
