package astrolab

import (
	"bytes"
	"context"
	"crypto/sha256"
	"embed"
	"encoding/hex"
	"fmt"
	"io/fs"
	"log/slog"
	"net/http"
	"net/url"
	"strings"
	"time"

	laravel "go.laravel.com"
	"go.laravel.com/config"
	"go.laravel.com/routing"
	"go.laravel.com/web"
)

// The pages at /astrolab. They are the PHP package's, in the same words, with its stylesheet and
// script (resources/dist holds a copy, which a test keeps the same).

//go:embed resources/views/*.html
var viewFiles embed.FS

//go:embed resources/dist/astrolab.css resources/dist/astrolab.js
var assetFiles embed.FS

var assetTypes = map[string]string{
	"astrolab.css": "text/css; charset=utf-8",
	"astrolab.js":  "text/javascript; charset=utf-8",
}

type dashboard struct {
	settings *Settings
	install  *installation // for the health page
	// client is the package's: its reports are the application's, also ones registered later.
	client *Client
	// quiet asks the engine for the pages; see [quietTransport].
	quiet *Client
	// base is the path of the pages with its leading slash, or "" at the root.
	base   string
	zone   *time.Location
	app    string
	debug  bool
	assets map[string]string // the address of each file, which changes with its content
}

// quietTransport is how the pages ask. A page refreshes by itself: in auto mode with no daemon
// every query would write a fallback warning to the log, so the pages ask without a logger, and
// the health page says the same thing once. Another transport, such as a fake, is used as it is.
type quietTransport struct {
	shared           *SwappableTransport
	engine, silenced *AutoTransport
}

func (t quietTransport) Send(op string, payload map[string]any) (*Response, error) {
	current := t.shared.Current()
	if auto, ok := current.(*AutoTransport); ok && auto == t.engine {
		return t.silenced.Send(op, payload)
	}
	return current.Send(op, payload)
}

// installDashboard adds the views and the routes. Both are the web group's, so the application's
// session and login apply.
func installDashboard(app *laravel.Registrar, s *Settings, install *installation, client *Client, shared *SwappableTransport) error {
	zone, err := time.LoadLocation(s.Dashboard.Timezone)
	if err != nil {
		return invalid("ASTROLAB_DASHBOARD_TIMEZONE", "must be a time zone name such as Africa/Cairo")
	}
	views, err := fs.Sub(viewFiles, "resources/views")
	if err != nil {
		return err
	}
	transport := quietTransport{shared: shared}
	if auto, ok := shared.Current().(*AutoTransport); ok {
		silenced := *auto
		silenced.Log = nil
		transport.engine, transport.silenced = auto, &silenced
	}
	quiet, err := NewClient(Config{Transport: transport, Security: s.Security})
	if err != nil {
		return err
	}
	d := &dashboard{
		settings: s, install: install, client: client, quiet: quiet, zone: zone,
		app: app.Config().App.Name, debug: app.Config().App.Debug, assets: map[string]string{},
	}
	if s.Dashboard.Path != "" {
		d.base = "/" + s.Dashboard.Path
	}
	for name := range assetTypes {
		body, err := assetFiles.ReadFile("resources/dist/" + name)
		if err != nil {
			return err
		}
		sum := sha256.Sum256(body)
		d.assets[name] = d.base + "/assets/" + name + "?v=" + hex.EncodeToString(sum[:6])
	}

	app.Views("astrolab", views)
	app.Web(func(route *routing.Router, cfg *config.Config) {
		if s.Dashboard.Domain != "" {
			route = route.Domain(s.Dashboard.Domain)
		}
		d.routes(route.Prefix(d.base).Name("astrolab.").Middleware(dashboardAccess{
			local: cfg.App.Env == config.Local, authorize: s.Dashboard.Authorize,
		}))
	})
	return nil
}

func (d *dashboard) routes(route *routing.Router) {
	route.Get("/", d.overview).Name("overview")
	route.Get("/reports", d.reports).Name("reports.index")
	route.Get("/reports/{report}", d.report).Name("reports.show")
	if d.settings.LogsEnabled {
		route.Get("/logs", d.logs).Name("logs")
		route.Get("/logs/{source}", d.logs).Name("logs.source")
		route.Get("/logs/{source}/{id}", d.entry).Name("logs.entry")
	}
	route.Get("/health", d.checks).Name("health")
	route.Get("/assets/{file}", d.asset).Name("asset")
}

// dashboardAccess lets everyone in in the local environment; elsewhere whoever the application's
// Authorize lets in, which by default is nobody.
type dashboardAccess struct {
	local     bool
	authorize func(context.Context) error
}

func (m dashboardAccess) Handle(r *web.Request, next web.Next) *web.Response {
	if m.local {
		return next(r)
	}
	if m.authorize == nil {
		return web.Abort(http.StatusForbidden)
	}
	if err := refusal(r, m.authorize); err != nil {
		return web.Fail(err)
	}
	return next(r)
}

// refusal asks the application. A panic is a no.
func refusal(r *web.Request, authorize func(context.Context) error) (err error) {
	defer func() {
		if recovered := recover(); recovered != nil {
			slog.WarnContext(r, "astrolab: Dashboard.Authorize panicked, so the request is refused", "panic", fmt.Sprint(recovered))
			err = &web.Error{Status: http.StatusForbidden}
		}
	}()
	return authorize(r)
}

func (d *dashboard) asset(r *web.Request) *web.Response {
	name := r.PathValue("file")
	kind, known := assetTypes[name]
	if !known {
		return web.Abort(http.StatusNotFound)
	}
	body, err := assetFiles.ReadFile("resources/dist/" + name)
	if err != nil {
		return web.Fail(err)
	}
	// The address changes with the file, so a browser never keeps an old one.
	return web.Text(string(bytes.Clone(body))).
		WithHeader("Content-Type", kind).
		WithHeader("Cache-Control", "private, max-age=31536000, immutable").
		WithHeader("X-Content-Type-Options", "nosniff")
}

// A page is what the layout needs, on every page.
type page struct {
	Title, App, Home, CSS, JS string
	Live                      bool
	Links                     []navLink
}

type navLink struct {
	Label, Href string
	Current     bool
}

func (d *dashboard) page(title, current string) page {
	p := page{Title: title, App: d.app, Home: d.url(""), CSS: d.assets["astrolab.css"], JS: d.assets["astrolab.js"]}
	for _, link := range d.links() {
		link.Current = link.Label == current
		p.Links = append(p.Links, link)
	}
	return p
}

func (d *dashboard) links() []navLink {
	links := []navLink{{Label: "Overview", Href: d.url("")}, {Label: "Reports", Href: d.url("/reports")}}
	if d.settings.LogsEnabled {
		links = append(links, navLink{Label: "Logs", Href: d.url("/logs")})
	}
	return append(links, navLink{Label: "Health", Href: d.url("/health")})
}

// url is an address under the pages, without a host.
func (d *dashboard) url(path string) string {
	if joined := d.base + path; joined != "" {
		return joined
	}
	return "/"
}

func query(values url.Values) string { return "?" + strings.ReplaceAll(values.Encode(), "+", "%20") }
