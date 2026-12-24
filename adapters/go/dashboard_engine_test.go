package astrolab_test

import (
	"fmt"
	"html"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"time"

	"go.laravel.com/laraveltest"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

var (
	entryLink = regexp.MustCompile(`href="(/astrolab/logs/app_log/[^"?]+)`)
	olderLink = regexp.MustCompile(`href="([^"]+)"[^>]*>\s*Older entries`)
)

// The log pages over a real engine and a real file, over the CLI and the daemon.
func TestTheLogPagesReadRealLogs(t *testing.T) {
	i := install(t, func(s *astrolab.Settings) {
		logs := s.Sources["app_log"]
		logs.Parser, logs.Glob = "laravel", "laravel*.log"
		s.Sources["app_log"] = logs
	})
	const total = 130
	var log strings.Builder
	for n := range total {
		at := time.Now().UTC().Add(time.Duration(n-total) * time.Minute).Format("2006-01-02 15:04:05")
		if n%13 == 0 {
			fmt.Fprintf(&log, "[%s] local.ERROR: Order %d failed {\"password\":\"hunter2\",\"exception\":\"[object] (RuntimeException(code: 0): Order %d failed at /srv/app/Pay.php:41)\n[stacktrace]\n#0 /srv/app/Order.php(7): charge()\n#1 {main}\n\"} \n", at, n, n)
			continue
		}
		fmt.Fprintf(&log, "[%s] local.INFO: Order %d paid <b>  \n", at, n)
	}
	if err := os.WriteFile(filepath.Join(i.base, "storage", "logs", "laravel.log"), []byte(log.String()), 0o640); err != nil {
		t.Fatal(err)
	}

	i.startDaemon(t)
	for _, mode := range []string{astrolab.ModeCLI, astrolab.ModeSocket} {
		t.Run(mode, func(t *testing.T) {
			site := laraveltest.New(t, i.options(mode), laraveltest.Env(map[string]string{"APP_BASE_PATH": i.base, "APP_ENV": "local"}))
			get := func(address string) string {
				t.Helper()
				response := site.Get(address)
				if response.Status != 200 {
					t.Fatalf("%s answered %d\n%s", address, response.Status, response.Body)
				}
				return response.Body
			}

			seen, pages := map[string]bool{}, 0
			for address := "/astrolab/logs/app_log"; address != ""; pages++ {
				body := get(address)
				for _, link := range entryLink.FindAllStringSubmatch(body, -1) {
					if seen[link[1]] {
						t.Fatalf("%s is on two pages", link[1])
					}
					seen[link[1]] = true
				}
				address = ""
				if older := olderLink.FindStringSubmatch(body); older != nil {
					address = html.UnescapeString(older[1])
				}
			}
			if len(seen) != total || pages < 2 {
				t.Fatalf("%d entries on %d pages, want %d on several", len(seen), pages, total)
			}

			failed := get("/astrolab/logs/app_log?level[]=error")
			links := entryLink.FindAllStringSubmatch(failed, -1)
			if len(links) != 10 {
				t.Fatalf("%d errors, want 10", len(links))
			}
			entry := get(links[0][1])
			for _, want := range []string{"RuntimeException", "/srv/app/Pay.php:41", "#0 /srv/app/Order.php(7)", "[hidden]"} {
				if !strings.Contains(entry, want) {
					t.Errorf("the entry does not show %q", want)
				}
			}
			if strings.Contains(entry, "hunter2") {
				t.Error("the entry shows a password")
			}
			if found := get("/astrolab/logs/app_log?q=hunter2"); entryLink.MatchString(found) {
				t.Error("a search finds a password")
			}
			if groups := get("/astrolab/logs/app_log?view=groups"); !strings.Contains(groups, "120 times") || !strings.Contains(groups, "10 times") {
				t.Error("the repeated entries are not two groups of 120 and 10")
			}
		})
	}
}
