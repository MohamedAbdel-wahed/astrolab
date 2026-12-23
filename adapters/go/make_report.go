package astrolab

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"go/format"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"unicode"

	laravel "go.laravel.com"
	"go.laravel.com/console"
)

var (
	// A type name, not a path: no separators, no traversal, StudlyCase.
	reportType  = regexp.MustCompile(`^[A-Z][A-Za-z0-9]{0,63}$`)
	packageWord = regexp.MustCompile(`^[a-z][a-z0-9_]*$`)
)

const reportStub = `package %[1]s

import astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"

// %[2]s is the %[3]q report.
type %[2]s struct{}

// Name is what the report is looked up by.
func (%[2]s) Name() string { return %[3]q }

// Query builds the report. The caller chooses the time window.
func (%[2]s) Query(q astrolab.Query) astrolab.Query {
	return q.Events("your_event").Count("events")
}
`

type makeReportCommand struct {
	install *installation
	force   bool
}

func (*makeReportCommand) Name() string        { return "astrolab:make-report" }
func (*makeReportCommand) Description() string { return "Create a report type" }

func (*makeReportCommand) Arguments() []laravel.Argument {
	return []laravel.Argument{{Name: "NAME", Description: "The report type's name, such as DailyRevenue", Required: true}}
}

func (c *makeReportCommand) Flags(flags *flag.FlagSet) {
	flags.BoolVar(&c.force, "force", false, "Overwrite an existing report")
}

func (c *makeReportCommand) Run(_ context.Context, out *console.Console) error {
	name := out.Args[0]
	kebab := kebabCase(name)
	if !reportType.MatchString(name) || len(kebab) > maxReportName {
		return errors.New("The report name must be a StudlyCase type name such as DailyRevenue.")
	}
	directory := c.install.settings.ReportsDir
	pkg := strings.ToLower(filepath.Base(directory))
	if !packageWord.MatchString(pkg) {
		return invalid("reports_dir", "must end in a directory that can name a Go package")
	}

	// The "_report" suffix keeps names such as DailyTest or Linux from becoming build constraints.
	file := strings.ReplaceAll(kebab, "-", "_") + "_report.go"
	target := filepath.Join(directory, file)
	if _, err := os.Stat(target); err == nil && !c.force {
		return errors.New(file + " already exists. Use --force to overwrite.")
	}
	source, err := format.Source(fmt.Appendf(nil, reportStub, pkg, name, kebab))
	if err != nil {
		return errors.New("astrolab: could not render the report.")
	}
	if os.MkdirAll(directory, 0o755) != nil || os.WriteFile(target, source, 0o644) != nil {
		return errors.New("astrolab: could not write the report.")
	}
	out.Success("Created " + file + ". List " + pkg + "." + name + "{} in the Reports setting of astrolab.NewPackage.")
	return nil
}

// kebabCase names a report as the PHP adapter does: HTTPErrors is "http-errors".
func kebabCase(name string) string {
	runes := []rune(name)
	var out strings.Builder
	for i, r := range runes {
		if i > 0 && unicode.IsUpper(r) {
			previous := runes[i-1]
			endsAcronym := unicode.IsUpper(previous) && i+1 < len(runes) && unicode.IsLower(runes[i+1])
			if unicode.IsLower(previous) || unicode.IsDigit(previous) || endsAcronym {
				out.WriteByte('-')
			}
		}
		out.WriteRune(unicode.ToLower(r))
	}
	return out.String()
}
