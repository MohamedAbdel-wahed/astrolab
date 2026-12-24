package astrolab_test

import (
	"encoding/json"
	"html"
	"maps"
	"net/url"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
	"go.laravel.com/config"
)

func logEntry(with ...any) map[string]any {
	entry := map[string]any{
		"id": "81-4096", "ts": "2026-12-24T09:00:05Z", "level": "ERROR", "channel": "production",
		"message": "Payment failed", "truncated": false,
	}
	for i := 0; i < len(with); i += 2 {
		entry[with[i].(string)] = with[i+1]
	}
	return entry
}

func requestEntry(with ...any) map[string]any {
	entry := map[string]any{
		"id": "7-12", "ts": "2026-12-24T09:00:05Z", "method": "GET", "path": "/orders/9", "endpoint": "/orders/:id",
		"status": json.Number("502"), "bytes": json.Number("12"), "seconds": json.Number("1.5"), "ip": "203.0.113.9",
	}
	for i := 0; i < len(with); i += 2 {
		entry[with[i].(string)] = with[i+1]
	}
	return entry
}

// logSite is a site whose log questions get answer, and whose charts get one column of levels.
type logSite struct {
	site
	asked  []map[string]any
	answer map[string]any
	fail   func(map[string]any) error
	levels []string
	day    string // the bucket of the chart's rows
}

func newLogSite(t *testing.T, configure ...func(*astrolab.Settings)) *logSite {
	t.Helper()
	nginx := func(s *astrolab.Settings) {
		s.Sources["nginx"] = astrolab.Source{Kind: "logs", Parser: "nginx_combined", BaseDir: t.TempDir(), Glob: "access.log*"}
	}
	l := &logSite{site: newSite(t, config.Local, nil, append([]func(*astrolab.Settings){nginx}, configure...)...), levels: []string{"ERROR"}, day: "2026-12-02T00:00:00Z"}
	l.entries(logEntry())
	l.engine.answer = func(op string, spec map[string]any) (map[string]any, error) {
		if op == "entries" {
			l.asked = append(l.asked, maps.Clone(spec))
			if l.fail != nil {
				if err := l.fail(spec); err != nil {
					return nil, err
				}
			}
			return l.answer, nil
		}
		if clock, ok := spec["time"].(map[string]any); ok && clock["bucket"] != nil {
			var rows [][]any
			for i, level := range l.levels {
				rows = append(rows, []any{l.day, level, json.Number(strconv.Itoa(100 - i))})
			}
			return table([]string{"bucket:timestamp", "level:string", "entries:i64"}, rows...), nil
		}
		return table([]string{"endpoint:string", "seconds_sum:f64"}, []any{"/slow", json.Number("2.5")}), nil
	}
	return l
}

func (l *logSite) entries(entries ...map[string]any) {
	list := []any{}
	for _, e := range entries {
		list = append(list, e)
	}
	l.answer = map[string]any{
		"source": "app_log", "parser": "laravel", "entries": list, "groups": []any{}, "next": nil,
		"complete": true, "reached": "2026-12-17T12:00:00Z", "unreadable_lines": json.Number("0"),
	}
}

// page asks for an address and returns the status and body.
func (l *logSite) page(address string) (int, string) {
	response := l.Get(address)
	return response.Status, response.Body
}

func (l *logSite) question(t *testing.T, address string) map[string]any {
	t.Helper()
	l.asked = nil
	l.Get(address).AssertOK()
	if len(l.asked) != 1 {
		t.Fatalf("%s asked %v", address, l.asked)
	}
	return l.asked[0]
}

// since is how long before now the question starts.
func since(t *testing.T, question map[string]any) time.Duration {
	t.Helper()
	from, err := time.Parse(time.RFC3339, question["from"].(string))
	if err != nil {
		t.Fatal(err)
	}
	return time.Since(from).Round(time.Minute)
}

var chartAttribute = regexp.MustCompile(`data-chart="([^"]+)"`)

func chartOf(t *testing.T, body string) (data struct {
	Links  []string
	Height int
	Series []struct{ Name, Slot string }
}) {
	t.Helper()
	found := chartAttribute.FindStringSubmatch(body)
	if found == nil {
		t.Fatalf("no chart in\n%s", body)
	}
	if err := json.Unmarshal([]byte(html.UnescapeString(found[1])), &data); err != nil {
		t.Fatal(err)
	}
	return data
}

func TestTheAddressBecomesTheQuestion(t *testing.T) {
	l := newLogSite(t)
	q := l.question(t, "/astrolab/logs?range=24h&level[]=Error&level[]=warning&q=card")
	if since(t, q) != 24*time.Hour {
		t.Errorf("from %v", q["from"])
	}
	delete(q, "from")
	if got, want := encoded(q), `{"levels":["error","warning"],"limit":50,"search":"card","source":"app_log"}`; got != want {
		t.Errorf("asked %s", got)
	}

	q = l.question(t, "/astrolab/logs/nginx?status=5xx&path=/orders&slow=1.5&level[]=error")
	delete(q, "from")
	if got := encoded(q); got != `{"limit":50,"min_seconds":1.5,"path":"/orders","source":"nginx","status_max":599,"status_min":500}` {
		t.Errorf("asked %s", got)
	}
	q = l.question(t, "/astrolab/logs/app_log?status=5xx&path=/x&slow=1")
	if len(q) != 3 {
		t.Errorf("asked %v", q)
	}
}

func encoded(value any) string {
	body, _ := json.Marshal(value)
	return string(body)
}

func TestWhatIsNotAValueIsIgnored(t *testing.T) {
	l := newLogSite(t)
	for _, query := range []string{
		"range=1y", "range[]=24h", "level=%3Cb%3E", "level[]=a%20b", "level[][]=x", "q[]=x", "q=", "q=%ff", "cursor[]=x",
		"from=2026-12-01T00:00:00Z", "from=yesterday&to=2026-12-02T00:00:00Z", "from=2026-12-02T00:00:00Z&to=2026-12-01T00:00:00Z",
		"status=9xx&slow=-1&path[]=x", "slow=abc", "at=-5", "at=99999999999", "view=pie", "q=" + strings.Repeat("a", 201),
	} {
		for _, source := range []string{"app_log", "nginx"} {
			q := l.question(t, "/astrolab/logs/"+source+"?"+query)
			if len(q) != 3 || since(t, q) != 7*24*time.Hour {
				t.Errorf("%s %s asked %v", source, query, q)
			}
		}
	}
}

func TestALevelMayBeWrittenWithItsPlace(t *testing.T) {
	q := newLogSite(t).question(t, "/astrolab/logs?level%5B0%5D=Error")
	if encoded(q["levels"]) != `["error"]` {
		t.Errorf("asked %v", q)
	}
}

func TestAColumnOfTheChartIsATime(t *testing.T) {
	l := newLogSite(t, func(s *astrolab.Settings) { s.Dashboard.Timezone = "Africa/Cairo" })
	l.day = "2026-12-01T22:00:00Z"
	_, body := l.page("/astrolab/logs?level[]=error&q=card")
	chart := chartOf(t, body)
	if chart.Height != 160 || len(chart.Links) == 0 {
		t.Fatalf("chart %+v", chart)
	}
	// A day starts where the dashboard's days do.
	first := "/astrolab/logs/app_log?from=2026-12-01T22%3A00%3A00Z&to=2026-12-02T22%3A00%3A00Z&range=7d&level%5B%5D=error&q=card"
	if !slices.Contains(chart.Links, first) {
		t.Fatalf("links %v", chart.Links)
	}
	if !strings.Contains(body, `<a href="`+html.EscapeString(first)+`">`) {
		t.Errorf("no row leads there:\n%s", body)
	}
	q := l.question(t, first)
	if q["from"] != "2026-12-01T22:00:00Z" || q["to"] != "2026-12-02T22:00:00Z" {
		t.Errorf("asked %v", q)
	}
	_, body = l.page(first)
	if !strings.Contains(body, `class="chip"`) || !strings.Contains(body, "2 Dec, 00:00 to 3 Dec, 00:00") {
		t.Errorf("no chip:\n%s", body)
	}
}

func TestEachLevelKeepsItsColourAndPlace(t *testing.T) {
	l := newLogSite(t)
	l.levels = []string{"DEBUG", "INFO", "NOTICE", "warn", "ERROR", "verbose", "fatal", "ALERT", "EMERGENCY"}
	_, body := l.page("/astrolab/logs")
	var got []string
	for _, one := range chartOf(t, body).Series {
		got = append(got, one.Name+"="+one.Slot)
	}
	want := "EMERGENCY=severe fatal=severe ALERT=severe ERROR=error warn=warning NOTICE=notice INFO=info DEBUG=debug verbose=other"
	if strings.Join(got, " ") != want {
		t.Errorf("series %v", got)
	}
}

func TestOlderEntriesKeepTheFiltersAndTheStart(t *testing.T) {
	l := newLogSite(t)
	l.answer["next"] = "c+1/="
	_, body := l.page("/astrolab/logs?q=a%20b")
	found := regexp.MustCompile(`<p class="older"><a href="([^"]+)"`).FindStringSubmatch(body)
	if found == nil {
		t.Fatalf("no older link:\n%s", body)
	}
	older, err := url.Parse(html.UnescapeString(found[1]))
	if err != nil || older.Query().Get("cursor") != "c+1/=" || older.Query().Get("q") != "a b" || older.Query().Get("at") == "" {
		t.Fatalf("older %q", found[1])
	}
	at := time.Now().Add(-2 * time.Hour).Unix()
	q := l.question(t, "/astrolab/logs?cursor=c1&at="+strconv.FormatInt(at, 10))
	if q["cursor"] != "c1" || since(t, q) != 7*24*time.Hour+2*time.Hour {
		t.Errorf("asked %v", q)
	}
	// An entry's page leads back to the same place.
	if !strings.Contains(body, `href="/astrolab/logs/app_log/81-4096?range=7d&amp;q=a%20b"`) {
		t.Errorf("no entry link:\n%s", body)
	}
}

func TestARefusedCursorStartsAgainAtTheNewest(t *testing.T) {
	l := newLogSite(t)
	l.fail = func(spec map[string]any) error {
		if spec["cursor"] != nil {
			return &astrolab.EngineError{Code: astrolab.CodeSpecInvalid, Message: "bad cursor"}
		}
		return nil
	}
	_, body := l.page("/astrolab/logs?cursor=" + strings.Repeat("c", 4002))
	if len(l.asked) != 2 || l.asked[1]["cursor"] != nil || len(l.asked[0]["cursor"].(string)) != 4002 || !strings.Contains(body, "Payment failed") {
		t.Errorf("asked %d times:\n%s", len(l.asked), body)
	}
}

func TestWhatTheListSays(t *testing.T) {
	l := newLogSite(t)
	l.entries()
	l.answer["complete"], l.answer["next"] = false, "more"
	_, body := l.page("/astrolab/logs")
	if !strings.Contains(body, "Nothing found back to 17 Dec, 12:00:00.") || !strings.Contains(body, "Keep looking") {
		t.Errorf("stopped early:\n%s", body)
	}
	l.entries()
	l.answer["unreadable_lines"] = json.Number("1200")
	_, body = l.page("/astrolab/logs?q=x")
	if !strings.Contains(body, "No entries match these filters.") || !strings.Contains(body, "1,200 lines belong to no entry") || strings.Contains(body, "Older entries") {
		t.Errorf("nothing matched:\n%s", body)
	}
	if _, body = l.page("/astrolab/logs"); !strings.Contains(body, "No entries in this time range.") {
		t.Errorf("empty:\n%s", body)
	}

	l.answer["groups"] = []any{logEntry("count", json.Number("1500"), "first", "2026-12-20T09:00:00Z", "last", "2026-12-23T09:00:00Z")}
	l.answer["complete"] = false
	q := l.question(t, "/astrolab/logs?view=groups&cursor=c1")
	if q["mode"] != "groups" || q["cursor"] != nil {
		t.Errorf("asked %v", q)
	}
	_, body = l.page("/astrolab/logs?view=groups")
	for _, want := range []string{"1,500 times", "first 20 Dec, 09:00:00", "23 Dec, 09:00:00", "Counted back to 17 Dec, 12:00:00 only."} {
		if !strings.Contains(body, want) {
			t.Errorf("no %q in\n%s", want, body)
		}
	}
}

func TestOnlyTheNewestPageUpdatesItself(t *testing.T) {
	l := newLogSite(t)
	for address, live := range map[string]bool{"/astrolab/logs": true, "/astrolab/logs?cursor=c": false, "/astrolab/logs?view=groups": false} {
		_, body := l.page(address)
		if strings.Contains(body, "data-live-toggle") != live {
			t.Errorf("%s: live %v", address, !live)
		}
	}
}

func TestFieldsLeftOutAndTheTime(t *testing.T) {
	l := newLogSite(t)
	l.entries(map[string]any{})
	for _, address := range []string{"/astrolab/logs", "/astrolab/logs/nginx", "/astrolab/logs/app_log/1-1", "/astrolab/logs/nginx/1-1"} {
		if status, body := l.page(address); status != 200 || strings.Contains(body, "could not be shown") {
			t.Errorf("%s: %d\n%s", address, status, body)
		}
	}
	for _, c := range []struct {
		source    string
		queryable []string
		timed     bool
	}{
		{"app_log", []string{"message"}, false}, {"app_log", []string{"ts"}, true},
		{"nginx", []string{"path"}, false}, {"nginx", []string{"time_local"}, true},
	} {
		l := newLogSite(t, func(s *astrolab.Settings) {
			source := s.Sources[c.source]
			if source.Kind == "" {
				source = astrolab.Source{Kind: "logs", Parser: "nginx_combined", BaseDir: t.TempDir(), Glob: "*"}
			}
			source.Queryable = c.queryable
			s.Sources[c.source] = source
		})
		q := l.question(t, "/astrolab/logs/"+c.source+"?from=2026-12-01T00:00:00Z&to=2026-12-02T00:00:00Z")
		if (q["from"] != nil) != c.timed {
			t.Errorf("%s %v: asked %v", c.source, c.queryable, q)
		}
	}
}

func TestOneEntryInFull(t *testing.T) {
	l := newLogSite(t)
	l.entries(logEntry(
		"message", "Payment failed\nsecond line",
		"context", map[string]any{"order": json.Number("7"), "url": "https://shop.example/pay?a=1&b=<2>"},
		"exception", map[string]any{"class": "PaymentError", "message": "declined", "file": "/srv/app/pay.go", "line": json.Number("41")},
		"trace", []any{"main.pay /srv/app/pay.go:41", "a /go/pkg/mod/x@v1/a.go:2", "b /srv/vendor/b.go:3", "c /srv/vendor/c.go:4"},
	))
	status, body := l.page("/astrolab/logs/app_log/81-4096?level%5B0%5D=error")
	text := html.UnescapeString(body)
	at := 0
	for _, want := range []string{"Back to App log", "channel production", "Payment failed", "second line", "PaymentError", "/srv/app/pay.go:41",
		`"order": 7`, `"url": "https://shop.example/pay?a=1&b=<2>"`, "pay.go:41", "3 framework lines", "vendor/c.go"} {
		i := strings.Index(text[at:], want)
		if i < 0 {
			t.Fatalf("no %q in order (%d):\n%s", want, status, text)
		}
		at += i
	}
	if !strings.Contains(text, `href="/astrolab/logs/app_log?level%5B0%5D=error"`) {
		t.Errorf("way back:\n%s", text)
	}
	if got := encoded(l.asked); got != `[{"id":"81-4096","mode":"entry","source":"app_log"}]` {
		t.Errorf("asked %s", got)
	}

	l.entries(requestEntry("target", "/orders/9?page=2", "protocol", "HTTP/1.1", "referer", "https://shop.example/", "user_agent", "curl/8", "user", "sam"))
	_, body = l.page("/astrolab/logs/nginx/7-12")
	for _, want := range []string{"<dt>Target</dt><dd>/orders/9?page=2</dd>", "HTTP/1.1", "<dt>Referrer</dt>", "<dt>User agent</dt><dd>curl/8</dd>", "<dt>Status</dt><dd>502</dd>"} {
		if !strings.Contains(body, want) {
			t.Errorf("no %q in\n%s", want, body)
		}
	}
	_, body = l.page("/astrolab/logs/nginx")
	for _, want := range []string{"GET /orders/9", `class="level bad">502`, "1.5 s · 203.0.113.9", "Slowest pages", "<h2>Requests</h2>"} {
		if !strings.Contains(body, want) {
			t.Errorf("no %q in\n%s", want, body)
		}
	}
}

func TestAnEntryThatIsNotThere(t *testing.T) {
	l := newLogSite(t)
	l.entries()
	l.Get("/astrolab/logs/app_log/81-1").AssertNotFound().AssertSee("no longer in the log")
	l.fail = func(map[string]any) error {
		return &astrolab.EngineError{Code: astrolab.CodeSpecInvalid, Message: "bad id"}
	}
	l.Get("/astrolab/logs/app_log/nonsense").AssertNotFound().AssertSee("no longer in the log")
	for _, address := range []string{"/astrolab/logs/nowhere/81-1", "/astrolab/logs/events/81-1", "/astrolab/logs/nowhere"} {
		l.Get(address).AssertNotFound().AssertDontSee("no longer in the log")
	}
}

func TestTextFromALogIsNeverHTML(t *testing.T) {
	const evil = `"><script>alert(1)</script>`
	l := newLogSite(t)
	hostile := logEntry("id", evil, "level", evil, "channel", evil, "message", evil,
		"context", map[string]any{evil: evil, "url": "javascript:alert(1)"},
		"exception", map[string]any{"class": evil, "message": evil, "file": evil, "line": json.Number("1")},
		"trace", []any{evil, "/vendor/" + evil, "/vendor/" + evil})
	l.entries(hostile)
	group := maps.Clone(hostile)
	group["count"], group["first"], group["last"] = json.Number("2"), evil, evil
	l.answer["groups"], l.answer["next"], l.answer["reached"] = []any{group}, evil, evil
	l.levels = []string{evil}

	check := func(address string) {
		t.Helper()
		status, body := l.page(address)
		if status != 200 || strings.Contains(body, "<script>alert") || strings.Contains(body, `href="javascript:`) || !strings.Contains(body, "&lt;script&gt;") {
			t.Errorf("%s: %d\n%s", address, status, body)
		}
	}
	check("/astrolab/logs?q=" + url.QueryEscape(evil) + "&level[]=error")
	check("/astrolab/logs?view=groups")
	check("/astrolab/logs/app_log/x")
	l.entries(requestEntry("method", evil, "path", evil, "ip", evil, "target", evil, "referer", "javascript:alert(1)", "user_agent", evil))
	check("/astrolab/logs/nginx?path=" + url.QueryEscape(evil))
	check("/astrolab/logs/nginx/x")
}

func TestAnOlderEngineSaysSoOnThePage(t *testing.T) {
	l := newLogSite(t)
	l.fail = func(map[string]any) error { return &astrolab.EngineError{Code: "unknown_op", Message: "no"} }
	l.Get("/astrolab/logs").AssertOK().AssertSee("This needs a newer engine").AssertSee("Entries by level").AssertSee("data-chart")
	l.Get("/astrolab/logs/app_log/1-1").AssertOK().AssertSee("This needs a newer engine")
}

func TestTheLogPagesSwitchOffAlone(t *testing.T) {
	for _, on := range []bool{true, false} {
		value := strconv.FormatBool(on)
		s := newSite(t, config.Local, map[string]string{"ASTROLAB_LOGS_ENABLED": value})
		body := s.Get("/astrolab/health").AssertOK().Body
		if strings.Contains(body, "/astrolab/logs") != on {
			t.Errorf("logs=%v: link", on)
		}
		want := 404
		if on {
			want = 200
		}
		s.engine.answer = func(string, map[string]any) (map[string]any, error) {
			return nil, &astrolab.EngineError{Code: "unknown_op", Message: "no"}
		}
		if got := s.Get("/astrolab/logs").Status; got != want {
			t.Errorf("logs=%v: %d", on, got)
		}
		if got := s.Get("/astrolab/logs/app_log/1-1").Status; got != want {
			t.Errorf("logs=%v: entry %d", on, got)
		}
	}
}

func TestTheLogPagesAreBehindTheGate(t *testing.T) {
	s := newSite(t, config.Production, nil)
	s.Get("/astrolab/logs").AssertForbidden()
	s.Get("/astrolab/logs/app_log/1-1").AssertForbidden()
	if len(s.engine.ops) != 0 {
		t.Errorf("asked %v", s.engine.ops)
	}
}

func TestADayColumnIsAsLongAsItsDay(t *testing.T) {
	l := newLogSite(t, func(s *astrolab.Settings) { s.Dashboard.Timezone = "America/New_York" })
	l.engine.answer = func(op string, _ map[string]any) (map[string]any, error) {
		if op == "entries" {
			return l.answer, nil
		}
		result := table([]string{"bucket:timestamp", "level:string", "entries:i64"},
			[]any{"2026-11-01T04:00:00Z", "error", json.Number("1")})
		result["meta"].(map[string]any)["effective_window"] = map[string]any{"from": "2026-11-01T04:00:00Z", "to": "2026-11-02T05:00:00Z"}
		return result, nil
	}
	// The clocks go back on the first of November: that day has 25 hours.
	_, body := l.page("/astrolab/logs")
	want := "/astrolab/logs/app_log?from=2026-11-01T04%3A00%3A00Z&to=2026-11-02T05%3A00%3A00Z&range=7d"
	if links := chartOf(t, body).Links; !slices.Equal(links, []string{want}) {
		t.Errorf("links %v", links)
	}
}
