package astrolab

import (
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"math"
	"slices"
	"strconv"
	"strings"
	"time"
)

// Turns the answer to any query into what a page draws: charts chosen by the shape of the query,
// and always a table with every number. It does no arithmetic on results beyond placing them.

const (
	maxTableRows = 500
	maxSeries    = 5
	maxBars      = 12
)

// zeroWhenMissing are the functions whose missing bucket means zero. For the others it means
// there is no value.
var zeroWhenMissing = map[string]bool{"count": true, "sum": true, "count_distinct": true}

// engineLabels are what the engine calls its own columns, in the reader's words.
var engineLabels = map[string]map[string]string{
	"funnel":    {"identities": "People", "conversion_from_start": "Of the start", "conversion_from_previous": "Of the step before"},
	"retention": {"cohort": "Started", "offset": "Day", "cohort_size": "People", "returned": "Came back", "rate": "Share", "censored": "Still open"},
	"threshold": {"window_start": "From", "window_end": "To", "breached": "Over the limit"},
	"aggregate": {"bucket": "Time"},
}

// The views below are read by the templates.

type presentation struct {
	Figures     []figure
	Charts      []chartView
	Funnels     []funnelView
	FunnelTotal int
	Cohorts     []cohortView
	Offsets     []int64
	Table       tableView
	Notes       []string
	Timezone    string
	Open        bool // the table starts open
}

type figure struct{ Label, Value string }

// A chartView is a chart over time (Data) or bars (Bars).
type chartView struct {
	Title        string
	Shown, Total int
	Data         *chartData
	Starts       []string // where each column of Data begins
	Bars         []bar
}

// chartData is what astrolab.js reads from data-chart.
type chartData struct {
	Type   string   `json:"type"`
	X      []string `json:"x"`
	When   []string `json:"when"`
	Series []series `json:"series"`
	// Where each column leads, and how tall the chart is, on the log pages.
	Links  []string `json:"links,omitempty"`
	Height int      `json:"height,omitempty"`
}

// JSON is Data for the chart's data attribute.
func (c chartView) JSON() (string, error) {
	body, err := json.Marshal(c.Data)
	return string(body), err
}

type series struct {
	Name   string     `json:"name"`
	Values []*float64 `json:"values"`
	Texts  []string   `json:"texts"`
	// Slot names a colour that means something; without one a series takes its colour in turn.
	Slot string `json:"slot,omitempty"`
}

// A slotName is a series name, in lower case, and its colour slot.
type slotName struct{ name, slot string }

type bar struct {
	Name, Text, Last, Href string
	Value, Width           float64
}

type funnelView struct {
	Name  string
	Steps []funnelStep
}

type funnelStep struct {
	Name, Text, FromStart, FromPrevious string
	Width                               float64
}

type cohortView struct {
	Name, Size string
	Cells      map[int64]cohortCell
}

// Cell is the zero cell where a cohort has none for the offset.
func (c cohortView) Cell(offset int64) cohortCell { return c.Cells[offset] }

type cohortCell struct {
	Text, Title string
	Level       int
	Open        bool
}

type tableView struct {
	Columns []tableColumn
	Rows    [][]tableCell
	Total   int
	Starts  []string // the bucket of each row
	Links   []string // where each row leads
}

// Link is where row i leads, or empty.
func (t tableView) Link(i int) string {
	if i < len(t.Links) {
		return t.Links[i]
	}
	return ""
}

type tableColumn struct {
	Label  string
	Number bool
}

type tableCell struct {
	Text   string
	Number bool
}

type column struct {
	name, label, kind, role, fn, currency string
	scale                                 int
	money                                 bool
}

type presenter struct {
	sources map[string]Source
	// slots gives series a colour of their own, in the order to list them. A name that is not
	// there is "other", listed last.
	slots []slotName
}

// present runs the query and describes its answer. No rows give nil.
func (p presenter) present(ctx context.Context, client *Client, q Query) (*presentation, error) {
	spec, err := q.Spec()
	if err != nil {
		return nil, err
	}
	result, err := client.Get(ctx, q)
	if err != nil {
		return nil, err
	}
	if len(result.Rows) == 0 {
		return nil, nil
	}

	window, _ := spec["time"].(map[string]any)
	timezone := cmp.Or(text(window["timezone"]), "UTC")
	zone, err := time.LoadLocation(timezone)
	if err != nil {
		zone = time.UTC
	}
	bucket := text(window["bucket"])
	query, _ := spec["query"].(map[string]any)
	source, _ := spec["source"].(map[string]any)
	kind := text(query["kind"])
	columns := p.columns(result.Meta.Columns, query, source)

	view := &presentation{Timezone: timezone}
	switch kind {
	case "funnel":
		view.funnel(result.Rows, columns)
	case "retention":
		view.retention(result.Rows, zone)
	case "aggregate":
		if bucket != "" && bucket != "none" && slices.ContainsFunc(columns, func(c column) bool { return c.name == "bucket" }) {
			view.Charts = overTime(result, columns, bucket, zone, p.slots)
		} else {
			view.summary(result.Rows, columns)
		}
	}
	view.Table = table(result.Rows, columns, bucket, zone)
	view.Notes = notes(result, text(source["kind"]) == "logs")
	return view, nil
}

func text(value any) string {
	s, _ := value.(string)
	return s
}

func (p presenter) columns(declared []Column, query, source map[string]any) []column {
	measures := map[string]map[string]any{}
	selected, _ := query["select"].([]map[string]any)
	if measure, ok := query["measure"].(map[string]any); ok {
		selected = append(slices.Clone(selected), measure)
	}
	for _, measure := range selected {
		measures[text(measure["as"])] = measure
	}
	grouped := map[string]bool{}
	groupBy, _ := query["group_by"].([]map[string]any)
	for _, by := range groupBy {
		grouped[cmp.Or(text(by["as"]), text(by["field"]))] = true
	}

	columns := make([]column, 0, len(declared))
	for _, c := range declared {
		measure := measures[c.Name]
		out := column{name: c.Name, kind: c.Type, fn: text(measure["fn"]), role: "dimension"}
		out.label = cmp.Or(engineLabels[text(query["kind"])][c.Name], label(c.Name))
		switch {
		case c.Type == "money":
			out.money, out.currency, out.scale = true, c.Currency, c.Scale
		// The average or a quantile of money comes back as a number of minor units.
		case slices.Contains([]string{"avg", "quantile", "min", "max", "sum"}, out.fn):
			if declared, ok := p.declaredMoney(source, text(measure["field"])); ok {
				out.money, out.currency, out.scale = true, declared.Currency, declared.Scale
			}
		}
		switch {
		case c.Type == "timestamp":
			out.role = "time"
		case !grouped[c.Name] && (c.Type == "i64" || c.Type == "f64" || c.Type == "money"):
			out.role = "measure"
		}
		columns = append(columns, out)
	}
	// Time first, then what the rows are about, then the numbers.
	order := map[string]int{"time": 0, "dimension": 1, "measure": 2}
	slices.SortStableFunc(columns, func(a, b column) int { return order[a.role] - order[b.role] })
	return columns
}

func (p presenter) declaredMoney(source map[string]any, field string) (Money, bool) {
	if text(source["kind"]) != "events" {
		return Money{}, false
	}
	declared, ok := p.sources[cmp.Or(text(source["name"]), "events")].Money[field]
	return declared, ok
}

// plotted is where a value goes on a chart's axis.
func plotted(value any, c column) *float64 {
	n, ok := number(value)
	if !ok {
		return nil
	}
	if c.money {
		n /= math.Pow10(c.scale)
	}
	return &n
}

func cellText(value any, c column, bucket string, zone *time.Location) string {
	switch v := value.(type) {
	case nil:
		return "none"
	case bool:
		if v {
			return "yes"
		}
		return "no"
	case string:
		if c.kind != "timestamp" {
			return v
		}
		if c.name == "bucket" && bucket != "" {
			if at, ok := parseInstant(v); ok {
				return bucketLongLabel(at.In(zone), bucket)
			}
		}
		if c.name == "cohort" {
			return formatTime(v, zone, layoutDate)
		}
		return formatTime(v, zone, layoutMinute)
	case int64, float64:
		n, _ := number(value)
		switch {
		case c.role == "measure" && c.money:
			return formatMoney(value, c.currency, c.scale)
		case c.role == "measure" && c.fn == "" && (c.name == "conversion_from_start" || c.name == "conversion_from_previous" || c.name == "rate"):
			return formatPercent(n)
		case c.role != "measure":
			if i, ok := value.(int64); ok {
				return strconv.FormatInt(i, 10)
			}
			return strconv.FormatFloat(n, 'f', -1, 64)
		}
		if i, ok := value.(int64); ok {
			return formatInt(i)
		}
		return formatFloat(n)
	}
	return fmt.Sprint(value)
}

// joined names a row by its dimensions.
func joined(row Row, columns []column, bucket string, zone *time.Location) string {
	var parts []string
	for _, c := range columns {
		if c.role == "dimension" {
			parts = append(parts, cellText(row[c.name], c, bucket, zone))
		}
	}
	return strings.Join(parts, " / ")
}

// overTime is one chart for each measure: two measures never share an axis.
func overTime(result *Result, columns []column, bucket string, zone *time.Location, slots []slotName) []chartView {
	var present []string
	for _, row := range result.Rows {
		present = append(present, text(row["bucket"]))
	}
	var window *Window
	if result.Meta.EffectiveWindow != nil {
		window = result.Meta.EffectiveWindow
	}
	points := timeline(present, bucket, zone, window)

	var names []string
	groups := map[string]map[int64]Row{}
	for _, row := range result.Rows {
		name := joined(row, columns, bucket, zone)
		if groups[name] == nil {
			groups[name] = map[int64]Row{}
			names = append(names, name)
		}
		if at, ok := parseInstant(text(row["bucket"])); ok {
			groups[name][at.Unix()] = row
		}
	}
	dimensions := slices.ContainsFunc(columns, func(c column) bool { return c.role == "dimension" })

	var charts []chartView
	for _, c := range columns {
		if c.role != "measure" {
			continue
		}
		additive := zeroWhenMissing[c.fn]
		all := make([]series, 0, len(names))
		for _, name := range names {
			one := series{Name: c.label, Values: []*float64{}, Texts: []string{}}
			if dimensions {
				one.Name = name
			}
			for _, at := range points {
				var value any
				if row, ok := groups[name][at.Unix()]; ok {
					value = row[c.name]
				} else if additive {
					value = int64(0)
				}
				// A sum over rows without the field is null, and stays "none" rather than zero.
				one.Values = append(one.Values, plotted(value, c))
				one.Texts = append(one.Texts, cellText(value, c, bucket, zone))
			}
			all = append(all, one)
		}
		slices.SortStableFunc(all, func(a, b series) int { return cmp.Compare(sum(b.Values), sum(a.Values)) })

		// Series with colours of their own keep one order, and none is left out: the rare one is
		// often the one that matters.
		most := maxSeries
		if len(slots) > 0 {
			rank := func(one series) int {
				name := strings.ToLower(one.Name)
				if i := slices.IndexFunc(slots, func(s slotName) bool { return s.name == name }); i >= 0 {
					return i
				}
				return len(slots)
			}
			slices.SortStableFunc(all, func(a, b series) int { return cmp.Compare(rank(a), rank(b)) })
			for i := range all {
				all[i].Slot = "other"
				if at := rank(all[i]); at < len(slots) {
					all[i].Slot = slots[at].slot
				}
			}
			most = len(all)
		}

		var starts []string
		for _, at := range points {
			starts = append(starts, at.UTC().Format(time.RFC3339))
		}
		data := &chartData{Type: "lines", X: []string{}, When: []string{}, Series: all[:min(len(all), most)]}
		if len(all) == 1 && additive {
			data.Type = "columns"
		}
		for _, at := range points {
			data.X = append(data.X, bucketLabel(at, bucket))
			data.When = append(data.When, bucketLongLabel(at, bucket))
		}
		title := c.label
		if c.money {
			title += " (" + c.currency + ")"
		}
		charts = append(charts, chartView{Title: title, Shown: len(data.Series), Total: len(all), Data: data, Starts: starts})
	}
	return charts
}

func sum(values []*float64) (total float64) {
	for _, value := range values {
		if value != nil {
			total += *value
		}
	}
	return total
}

// summary is for an answer without time: one row is a set of figures, more rows are bars.
func (view *presentation) summary(rows []Row, columns []column) {
	if !slices.ContainsFunc(columns, func(c column) bool { return c.role != "measure" }) {
		for _, c := range columns {
			view.Figures = append(view.Figures, figure{c.label, cellText(rows[0][c.name], c, "", time.UTC)})
		}
		return
	}
	for _, c := range columns {
		if c.role != "measure" {
			continue
		}
		var bars []bar
		for _, row := range rows {
			value, ok := number(row[c.name])
			if !ok {
				continue
			}
			var parts []string
			for _, by := range columns {
				if by.role != "measure" {
					parts = append(parts, cellText(row[by.name], by, "", time.UTC))
				}
			}
			bars = append(bars, bar{Name: strings.Join(parts, " / "), Value: value, Text: cellText(row[c.name], c, "", time.UTC)})
		}
		slices.SortStableFunc(bars, func(a, b bar) int { return cmp.Compare(b.Value, a.Value) })
		// Bars start at zero, so a negative value has no bar to draw; the table has it.
		if len(bars) > 0 && bars[len(bars)-1].Value >= 0 {
			shown := widths(bars[:min(len(bars), maxBars)])
			view.Charts = append(view.Charts, chartView{Title: c.label, Shown: len(shown), Total: len(bars), Bars: shown})
		}
	}
}

// widths gives each bar its share of the longest, in percent.
func widths(bars []bar) []bar {
	most := 0.0
	for _, b := range bars {
		most = max(most, b.Value)
	}
	for i := range bars {
		if most > 0 {
			bars[i].Width = percentWidth(bars[i].Value / most)
		}
	}
	return bars
}

func percentWidth(ratio float64) float64 { return math.Round(ratio*10000) / 100 }

func (view *presentation) funnel(rows []Row, columns []column) {
	var groupedBy []column
	for _, c := range columns {
		if c.role == "dimension" && c.name != "event" {
			groupedBy = append(groupedBy, c)
		}
	}
	at := map[string]int{}
	for _, row := range rows {
		name := joined(row, groupedBy, "", time.UTC)
		i, seen := at[name]
		if !seen {
			i = len(view.Funnels)
			at[name] = i
			view.Funnels = append(view.Funnels, funnelView{Name: name})
		}
		people, _ := number(row["identities"])
		fromStart, _ := number(row["conversion_from_start"])
		fromPrevious, _ := number(row["conversion_from_previous"])
		view.Funnels[i].Steps = append(view.Funnels[i].Steps, funnelStep{
			Name: label(text(row["event"])), Text: formatInt(int64(people)), Width: percentWidth(fromStart),
			FromStart: formatPercent(fromStart), FromPrevious: formatPercent(fromPrevious),
		})
	}
	view.FunnelTotal = len(view.Funnels)
	view.Funnels = view.Funnels[:min(len(view.Funnels), maxSeries)]
}

func (view *presentation) retention(rows []Row, zone *time.Location) {
	sizes := map[string]int64{}
	cells := map[string]map[int64]cohortCell{}
	for _, row := range rows {
		cohort := text(row["cohort"])
		offset, _ := row["offset"].(int64)
		size, _ := row["cohort_size"].(int64)
		returned, _ := row["returned"].(int64)
		censored, _ := row["censored"].(bool)
		if !slices.Contains(view.Offsets, offset) {
			view.Offsets = append(view.Offsets, offset)
		}
		sizes[cohort] = max(sizes[cohort], size)
		cell := cohortCell{Text: "not yet", Title: formatInt(returned) + " of " + formatInt(size) + " came back"}
		if censored {
			cell.Title += ". Not everyone has reached this day yet"
		}
		if rate, ok := number(row["rate"]); ok {
			cell.Text, cell.Level, cell.Open = formatPercent(rate), min(6, int(math.Ceil(rate*6))), censored
		}
		if cells[cohort] == nil {
			cells[cohort] = map[int64]cohortCell{}
		}
		cells[cohort][offset] = cell
	}
	slices.Sort(view.Offsets)
	started := make([]string, 0, len(cells))
	for cohort := range cells {
		started = append(started, cohort)
	}
	slices.Sort(started)
	for _, cohort := range started {
		view.Cohorts = append(view.Cohorts, cohortView{
			Name: formatTime(cohort, zone, layoutDate), Size: formatInt(sizes[cohort]), Cells: cells[cohort],
		})
	}
}

func table(rows []Row, columns []column, bucket string, zone *time.Location) tableView {
	view := tableView{Total: len(rows)}
	for _, c := range columns {
		view.Columns = append(view.Columns, tableColumn{c.label, c.role == "measure"})
	}
	for _, row := range rows[:min(len(rows), maxTableRows)] {
		cells := make([]tableCell, len(columns))
		for i, c := range columns {
			cells[i] = tableCell{cellText(row[c.name], c, bucket, zone), c.role == "measure"}
		}
		view.Rows = append(view.Rows, cells)
		view.Starts = append(view.Starts, text(row["bucket"]))
	}
	return view
}

func notes(result *Result, logs bool) []string {
	var out []string
	if rows := len(result.Rows); rows > maxTableRows {
		out = append(out, fmt.Sprintf("The table shows the first %s of %s rows.", formatInt(maxTableRows), formatInt(int64(rows))))
	}
	if result.Meta.Truncated {
		out = append(out, "The engine stopped at its row limit: this is not everything.")
	}
	if n := result.Meta.SkippedLines; n > 0 {
		why := " lines could not be read and are not counted."
		if logs {
			why = " lines are not counted: they are not entries of their own, such as the lines of a stack trace."
		}
		out = append(out, formatInt(n)+why)
	}
	if n := result.Meta.SkippedNullIdentity; n > 0 {
		out = append(out, formatInt(n)+" events have no user and are not counted.")
	}
	return out
}
