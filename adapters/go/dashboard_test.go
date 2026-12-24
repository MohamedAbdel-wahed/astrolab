package astrolab_test

import (
	"context"
	"encoding/json"
	"errors"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"testing"

	laravel "go.laravel.com"
	"go.laravel.com/auth"
	"go.laravel.com/config"
	"go.laravel.com/laraveltest"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

// pageEngine answers what a test scripts and remembers what was asked.
type pageEngine struct {
	mu     sync.Mutex
	answer func(op string, spec map[string]any) (map[string]any, error)
	ops    []string
	specs  []map[string]any
}

func (e *pageEngine) Send(op string, spec map[string]any) (*astrolab.Response, error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.ops, e.specs = append(e.ops, op), append(e.specs, spec)
	result, err := e.answer(op, spec)
	if err != nil {
		return nil, err
	}
	return &astrolab.Response{Result: result, Transport: "fake"}, nil
}

func table(columns []string, rows ...[]any) map[string]any {
	declared, out := []any{}, []any{}
	for _, c := range columns {
		name, kind, _ := strings.Cut(c, ":")
		column := map[string]any{"name": name, "type": kind}
		if kind == "money" {
			column["currency"], column["scale"] = "EGP", json.Number("2")
		}
		declared = append(declared, column)
	}
	for _, row := range rows {
		object := map[string]any{}
		for i, value := range row {
			name, _, _ := strings.Cut(columns[i], ":")
			object[name] = value
		}
		out = append(out, object)
	}
	zero := json.Number("0")
	return map[string]any{"rows": out, "meta": map[string]any{
		"columns": declared, "rows_scanned": zero, "skipped_lines": zero, "duration_ms": zero,
		"effective_window": map[string]any{"from": "2026-12-01T00:00:00Z", "to": "2026-12-05T00:00:00Z"},
	}}
}

// overviewAnswers is what the engine says to the overview's four questions.
func overviewAnswers(event string) func(string, map[string]any) (map[string]any, error) {
	return func(op string, spec map[string]any) (map[string]any, error) {
		if op == "version" {
			return map[string]any{"version": "0.1.0"}, nil
		}
		query := spec["query"].(map[string]any)
		var by []string
		if groups, ok := query["group_by"].([]map[string]any); ok {
			for _, g := range groups {
				by = append(by, g["field"].(string))
			}
		}
		n := func(i string) json.Number { return json.Number(i) }
		switch {
		case slices.Equal(by, []string{"ts", "event"}):
			return table([]string{"ts:string", "event:string", "n:i64"}, []any{"2026-12-04T09:59:00Z", event, n("12")}), nil
		case slices.Equal(by, []string{"event"}):
			return table([]string{"event:string", "events:i64", "last:string"}, []any{event, n("4683"), "2026-12-04T09:59:00Z"}), nil
		case spec["time"].(map[string]any)["bucket"] != nil:
			return table([]string{"bucket:timestamp", "events:i64"}, []any{"2026-12-01T00:00:00Z", n("5")}, []any{"2026-12-03T00:00:00Z", n("7")}), nil
		}
		return table([]string{"events:i64", "users:i64"}, []any{n("4683"), n("657")}), nil
	}
}

type pageReport struct{}

func (pageReport) Name() string { return "daily-revenue" }
func (pageReport) Query(q astrolab.Query) astrolab.Query {
	return q.Events("order_paid").Sum("amount", "amount_sum").Daily()
}

type site struct {
	*laraveltest.Client
	engine *pageEngine
}

// newSite is an application with the package, in an environment, whose engine is scripted.
func newSite(t *testing.T, environment config.Environment, env map[string]string, configure ...func(*astrolab.Settings)) site {
	t.Helper()
	all := []func(*astrolab.Settings){func(s *astrolab.Settings) { s.Reports = []astrolab.Report{pageReport{}} }}
	client := laraveltest.New(t, laravel.Options{
		Packages: []laravel.Package{astrolab.NewPackage(append(all, configure...)...)},
	}, laraveltest.Env(withEnvironment(env, environment)))
	engine := &pageEngine{answer: overviewAnswers("order_paid")}
	astrolab.From(client.Context()).Transport().(*astrolab.SwappableTransport).Swap(engine)
	return site{client, engine}
}

func withEnvironment(env map[string]string, environment config.Environment) map[string]string {
	out := map[string]string{"APP_ENV": string(environment), "APP_DEBUG": "false", "APP_URL": "http://example.com"}
	maps.Copy(out, env)
	return out
}

var pagePaths = []string{"/astrolab", "/astrolab/reports", "/astrolab/reports/daily-revenue", "/astrolab/health", "/astrolab/assets/astrolab.js"}

func TestOnlyTheLocalEnvironmentIsOpen(t *testing.T) {
	for _, environment := range []config.Environment{config.Production, config.Staging, config.Testing, "Local", "local2"} {
		s := newSite(t, environment, nil)
		for _, path := range pagePaths {
			s.Get(path).AssertForbidden()
		}
		if len(s.engine.ops) != 0 {
			t.Errorf("%q: the engine was asked %v", environment, s.engine.ops)
		}
	}
	s := newSite(t, config.Local, nil)
	s.Get("/astrolab").AssertOK().AssertSee("4,683").AssertSee("657").AssertSee("order_paid")
}

func TestTheApplicationSaysWhoMayEnter(t *testing.T) {
	var allowed bool
	s := newSite(t, config.Production, nil, func(s *astrolab.Settings) {
		s.Dashboard.Authorize = func(context.Context) error { return auth.Allow(allowed) }
	})
	for _, path := range pagePaths {
		s.Get(path).AssertForbidden()
	}
	allowed = true
	for _, path := range []string{"/astrolab", "/astrolab/reports", "/astrolab/assets/astrolab.css"} {
		s.Get(path).AssertOK()
	}
}

type viewer struct{ ID int }

// An application that signs nobody in makes auth.Authorize panic: that is a refusal, not a 500
// and never a yes.
func TestAGateThatCannotBeAskedRefuses(t *testing.T) {
	for name, gate := range map[string]func(context.Context) error{
		"no guard": func(ctx context.Context) error {
			return auth.Authorize(ctx, auth.Ability[viewer](func(context.Context, *viewer) error { return nil }))
		},
		"a panic": func(context.Context) error { panic("boom") },
	} {
		s := newSite(t, config.Production, nil, func(s *astrolab.Settings) { s.Dashboard.Authorize = gate })
		s.Get("/astrolab").AssertForbidden()
		if len(s.engine.ops) != 0 {
			t.Errorf("%s: asked %v", name, s.engine.ops)
		}
	}
	s := newSite(t, config.Production, nil, func(s *astrolab.Settings) {
		s.Dashboard.Authorize = func(context.Context) error { return errors.New("the database is away") }
	})
	s.Get("/astrolab").AssertInternalServerError()
}

func TestThePagesAnswerOnlyGET(t *testing.T) {
	s := newSite(t, config.Local, nil)
	for _, path := range pagePaths {
		if status := s.Post(path, nil).Status; status != 404 && status != 405 && status != 419 {
			t.Errorf("POST %s: %d", path, status)
		}
		if status := s.Delete(path).Status; status != 404 && status != 405 && status != 419 {
			t.Errorf("DELETE %s: %d", path, status)
		}
	}
}

func TestSwitchedOffThereAreNoPages(t *testing.T) {
	for _, env := range []map[string]string{
		{"ASTROLAB_DASHBOARD_ENABLED": "false"}, {"ASTROLAB_DASHBOARD_ENABLED": "off"},
		{"ASTROLAB_ENABLED": "false"}, {"ASTROLAB_ENABLED": "0"},
	} {
		s := newSite(t, config.Local, env)
		for _, path := range pagePaths {
			s.Get(path).AssertNotFound()
		}
	}
}

func TestAnotherPathAndDomain(t *testing.T) {
	s := newSite(t, config.Local, map[string]string{"ASTROLAB_DASHBOARD_PATH": "/admin/stats/", "ASTROLAB_DASHBOARD_DOMAIN": "stats.example.com"})
	s.Get("http://stats.example.com/admin/stats").AssertOK().AssertSee(`href="/admin/stats/health"`).AssertSee(`/admin/stats/assets/astrolab.css?v=`)
	s.Get("http://example.com/admin/stats").AssertNotFound()
	s.Get("http://stats.example.com/astrolab").AssertNotFound()

	root := newSite(t, config.Local, map[string]string{"ASTROLAB_DASHBOARD_PATH": "/"})
	root.Get("/").AssertOK().AssertSee(`href="/health"`)
	root.Get("/health").AssertOK()
}

func TestOneEventIsKeptWhenTheRangeChanges(t *testing.T) {
	s := newSite(t, config.Local, nil)
	s.Get("/astrolab?range=30d&event=order_paid").AssertOK().AssertSee("?range=90d&amp;event=order_paid")
	for _, spec := range s.engine.specs {
		if events := spec["query"].(map[string]any)["events"]; !slices.Equal(events.([]string), []string{"order_paid"}) {
			t.Errorf("asked about %v", events)
		}
	}
	if last := s.engine.specs[0]["time"].(map[string]any)["last"]; !maps.Equal(toInts(last), map[string]int{"days": 30}) {
		t.Errorf("window %v", last)
	}
}

func toInts(value any) map[string]int {
	out := map[string]int{}
	for key, n := range value.(map[string]any) {
		out[key] = n.(int)
	}
	return out
}

func TestAHostileQueryString(t *testing.T) {
	s := newSite(t, config.Local, nil)
	for _, event := range []string{"%3Cscript%3E", "a%22b", "", "a+b"} {
		s.Get("/astrolab?event=" + event).AssertNotFound()
	}
	if len(s.engine.specs) != 0 {
		t.Fatalf("asked %v", s.engine.specs)
	}
	s.Get("/astrolab?range[]=x&range=%22%3E%3Cimg%3E").AssertOK().AssertDontSee("<img")
	if last := s.engine.specs[0]["time"].(map[string]any)["last"]; !maps.Equal(toInts(last), map[string]int{"days": 7}) {
		t.Errorf("window %v", last)
	}
}

func TestANameFromTheDataIsNeverHTML(t *testing.T) {
	const hostile = `"><img src=x onerror=alert(1)><script>x</script>`
	s := newSite(t, config.Local, nil)
	s.engine.answer = overviewAnswers(hostile)
	body := s.Get("/astrolab").AssertOK().Body
	if strings.Contains(body, "<img") || strings.Contains(body, "<script>x") || strings.Contains(body, `"><`+"img") || !strings.Contains(body, "&lt;img") {
		t.Errorf("the name was not escaped:\n%s", body)
	}

	// In a report: a heading of a chart, a row's name and a cell.
	s.engine.answer = func(string, map[string]any) (map[string]any, error) {
		return table([]string{"bucket:timestamp", hostile + ":string", "amount_sum:i64"},
			[]any{"2026-12-01T00:00:00Z", hostile, json.Number("1")}), nil
	}
	body = s.Get("/astrolab/reports/daily-revenue").AssertOK().Body
	if strings.Contains(body, "<img") || strings.Contains(body, "<script>x") || !strings.Contains(body, "&lt;img") {
		t.Errorf("the report was not escaped:\n%s", body)
	}
}

func TestNoEventsYet(t *testing.T) {
	s := newSite(t, config.Local, nil)
	s.engine.answer = func(string, map[string]any) (map[string]any, error) {
		return table([]string{"events:i64", "users:i64"}), nil
	}
	s.Get("/astrolab").AssertOK().AssertSee("astrolab.Track(").AssertDontSee("data-live-part")
}

func TestAPartThatFails(t *testing.T) {
	fail := func(_ string, spec map[string]any) (map[string]any, error) {
		if spec["time"].(map[string]any)["bucket"] != nil {
			return nil, &astrolab.EngineError{Code: astrolab.CodeLimitExceeded, Message: "secret detail"}
		}
		return overviewAnswers("order_paid")("query", spec)
	}
	s := newSite(t, config.Local, nil)
	s.engine.answer = fail
	s.Get("/astrolab").AssertOK().AssertSee("There is too much data for this").AssertSee("limit_exceeded").AssertSee("4,683").AssertDontSee("secret detail")
}

func TestReportsAreListedAndShown(t *testing.T) {
	s := newSite(t, config.Local, nil)
	s.engine.answer = func(string, map[string]any) (map[string]any, error) {
		return table([]string{"bucket:timestamp", "amount_sum:money"}, []any{"2026-12-01T00:00:00Z", "9007199254740993"}), nil
	}
	s.Get("/astrolab/reports").AssertOK().AssertSee("Daily revenue").AssertSee("/astrolab/reports/daily-revenue")
	s.Get("/astrolab/reports/daily-revenue?range=24h").AssertOK().AssertSee("90,071,992,547,409.93 EGP").AssertSee(`<details class="data" open>`)
	if last := s.engine.specs[0]["time"].(map[string]any)["last"]; !maps.Equal(toInts(last), map[string]int{"hours": 24}) {
		t.Errorf("window %v", last)
	}
	s.Get("/astrolab/reports/no-such-report").AssertNotFound()
	s.Get("/astrolab/reports/%3Cimg%3E").AssertNotFound()
}

func TestHealthShowsTheProblemsFirst(t *testing.T) {
	s := newSite(t, config.Local, nil)
	s.engine.answer = func(string, map[string]any) (map[string]any, error) { return map[string]any{"version": "0.1.0"}, nil }
	s.Get("/astrolab/health").AssertOK().AssertSeeInOrder("need", "Needs fixing", "Engine binary", "Good to know", "Working")
}

func TestTwoFilesAreServedAndNothingElse(t *testing.T) {
	s := newSite(t, config.Local, nil)
	s.Get("/astrolab/assets/astrolab.css").AssertOK().AssertHeader("Content-Type", "text/css; charset=utf-8").AssertHeader("X-Content-Type-Options", "nosniff")
	s.Get("/astrolab/assets/astrolab.js").AssertOK().AssertHeader("Content-Type", "text/javascript; charset=utf-8")
	for _, file := range []string{"other.js", "astrolabxjs", "..%2Fviews%2Foverview.html", "%2E%2E%2Fviews%2Fhealth.html"} {
		s.Get("/astrolab/assets/" + file).AssertNotFound()
	}
}

// The stylesheet and the script are the PHP package's. When this fails, copy them again from
// adapters/laravel-php/resources/dist.
func TestTheAssetsAreThePHPPackages(t *testing.T) {
	if _, err := os.Stat("../laravel-php"); errors.Is(err, fs.ErrNotExist) {
		t.Skip("the module alone, without the repository")
	}
	for _, name := range []string{"astrolab.css", "astrolab.js"} {
		ours, err := os.ReadFile(filepath.Join("resources", "dist", name))
		if err != nil {
			t.Fatal(err)
		}
		theirs, err := os.ReadFile(filepath.Join("..", "laravel-php", "resources", "dist", name))
		if err != nil {
			t.Fatal(err)
		}
		if string(ours) != string(theirs) {
			t.Errorf("%s differs from the PHP package's", name)
		}
	}
}

func TestNothingComesFromAnotherServer(t *testing.T) {
	files, _ := filepath.Glob("resources/*/*")
	if len(files) < 9 {
		t.Fatalf("%v", files)
	}
	outside := regexp.MustCompile(`https?://|url\(|@import|<script>`)
	for _, file := range files {
		body, err := os.ReadFile(file)
		if err != nil {
			t.Fatal(err)
		}
		// The one address is the name of the SVG format; nothing is loaded from it.
		if found := outside.FindString(strings.ReplaceAll(string(body), "http://www.w3.org/2000/svg", "")); found != "" {
			t.Errorf("%s has %q", file, found)
		}
	}
}
