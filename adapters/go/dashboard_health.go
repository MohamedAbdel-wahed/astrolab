package astrolab

import (
	"regexp"
	"strconv"
	"strings"
	"unicode"

	"go.laravel.com/web"
)

type healthPage struct {
	page
	Verdict string
	Bad     bool
	Groups  []healthGroup
}

type healthGroup struct {
	Title, Class, Mark string
	Checks             []healthCheck
}

type healthCheck struct{ Name, Message string }

// engineLine is one line of the engine's own checks: `[PASS] 1  what`.
var engineLine = regexp.MustCompile(`^\[(PASS|WARN|FAIL)\]\s+\S+\s+(.+)$`)

// splitEngine gives the engine's checks a row each.
func splitEngine(one check) []check {
	var checks []check
	for line := range strings.SplitSeq(one.message, "\n") {
		if found := engineLine.FindStringSubmatch(strings.TrimSpace(line)); found != nil {
			checks = append(checks, check{found[1], "engine", found[2]})
		}
	}
	if len(checks) == 0 {
		return []check{one}
	}
	return checks
}

// healthOf groups the checks, the ones that need attention first.
func healthOf(found []check) healthPage {
	groups := map[string][]healthCheck{}
	for _, one := range found {
		rows := []check{one}
		if one.name == engineCheck {
			rows = splitEngine(one)
		}
		for _, row := range rows {
			name := []rune(row.name)
			if len(name) > 0 {
				name[0] = unicode.ToUpper(name[0])
			}
			groups[row.status] = append(groups[row.status], healthCheck{string(name), row.message})
		}
	}
	data := healthPage{Verdict: "Everything works."}
	if n := len(groups[checkFail]); n > 0 {
		data.Bad = true
		data.Verdict = strconv.Itoa(n) + " things need fixing."
		if n == 1 {
			data.Verdict = "1 thing needs fixing."
		}
	} else if n := len(groups[checkWarn]); n > 0 {
		data.Verdict = "Everything works. " + strconv.Itoa(n) + " notes to read when you have time."
		if n == 1 {
			data.Verdict = "Everything works. 1 note to read when you have time."
		}
	}
	for _, group := range []healthGroup{
		{Title: "Needs fixing", Class: "bad", Mark: "×", Checks: groups[checkFail]},
		{Title: "Good to know", Class: "warn", Mark: "!", Checks: groups[checkWarn]},
		{Title: "Working", Class: "good", Mark: "✓", Checks: groups[checkPass]},
	} {
		if len(group.Checks) > 0 {
			data.Groups = append(data.Groups, group)
		}
	}
	return data
}

func (d *dashboard) checks(r *web.Request) *web.Response {
	found, err := d.install.check(r, d.quiet.Transport(), d.client.ReportNames())
	if err != nil {
		return web.Fail(err)
	}
	data := healthOf(found)
	data.page = d.page("Health", "Health")
	return web.View("astrolab::health", data)
}
