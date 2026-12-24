package astrolab

import (
	"fmt"
	"maps"
	"regexp"
	"slices"
)

// The codes of a [*ReportError].
const (
	CodeInvalidReportName   = "invalid_report_name"
	CodeReportNameCollision = "report_name_collision"
	CodeUnknownReport       = "unknown_report"
)

// A Report is a named, reusable query. The time window is not part of it: the caller of
// [Client.Report] chooses that.
type Report interface {
	// Name is the kebab-case name the report is looked up by, such as "daily-revenue".
	Name() string
	// Query builds the report on q, a fresh aggregate query over the default event source. It may
	// return a different query altogether, such as [OnLogs] or [Funnel].
	Query(q Query) Query
}

// A ReportError is a report that could not be registered or found.
type ReportError struct {
	// Code is one of the report codes above.
	Code string
	// Message names the report, and for a collision both types.
	Message string
}

func (e *ReportError) Error() string { return e.Message }

// reportName is kebab-case, within the 64 characters the spec allows its `report` identifier.
var reportName = regexp.MustCompile(`^[a-z][a-z0-9]*(-[a-z0-9]+)*$`)

const maxReportName = 64

// RegisterReports adds reports to this client. An invalid name or a name already taken refuses
// the whole call, so nothing is half registered.
func (c *Client) RegisterReports(reports ...Report) error {
	// Names are read before locking: Name is the caller's code.
	names := make([]string, len(reports))
	for i, report := range reports {
		if report == nil {
			return &ReportError{Code: CodeInvalidReportName, Message: "a nil report cannot be registered."}
		}
		names[i] = report.Name()
		if len(names[i]) > maxReportName || !reportName.MatchString(names[i]) {
			return &ReportError{Code: CodeInvalidReportName, Message: fmt.Sprintf(
				"%T has the invalid report name %s: use kebab-case, such as \"daily-revenue\", "+
					"of at most %d characters.", report, show(names[i]), maxReportName)}
		}
	}

	c.mu.Lock()
	defer c.mu.Unlock()
	next := maps.Clone(c.reports)
	for i, report := range reports {
		if first, taken := next[names[i]]; taken {
			return &ReportError{Code: CodeReportNameCollision, Message: fmt.Sprintf(
				"the report name %q is claimed by both %T and %T.", names[i], first, report)}
		}
		next[names[i]] = report
	}
	c.reports = next
	return nil
}

// ReportNames lists the registered reports in order.
func (c *Client) ReportNames() []string {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return slices.Sorted(maps.Keys(c.reports))
}

// Report returns the named report's query, ready for a time window. The error is an unknown name;
// a mistake inside the report surfaces from the query, as with any other.
func (c *Client) Report(name string) (Query, error) {
	c.mu.RLock()
	report, ok := c.reports[name]
	c.mu.RUnlock()
	if !ok {
		return Query{}, &ReportError{Code: CodeUnknownReport, Message: "no report named " + show(name) + "."}
	}
	return report.Query(New()).Named(name), nil
}

// reportType is the Go type of a registered report, for the dashboard's list.
func (c *Client) reportType(name string) string {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return fmt.Sprintf("%T", c.reports[name])
}
