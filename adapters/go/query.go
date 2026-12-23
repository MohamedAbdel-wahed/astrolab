package astrolab

import (
	"bytes"
	"encoding/json"
	"regexp"
	"strings"
	"time"
)

// A Measure is one entry of the spec's `select`: an aggregate function, its output name, and
// optionally the field it reads and a filter that applies to that measure alone.
//
// The per-measure filter is why errorRate() is ONE query: without it an adapter would run two
// queries and join them, putting execution logic outside the engine (Principle I).
type Measure struct {
	// As is the output column name. Empty means `<field>_<fn>`.
	As string
	// Fn is the closed aggregate: count, sum, avg, min, max, count_distinct, quantile.
	Fn string
	// Field is the field read, empty for count.
	Field string
	// Q is the quantile in (0,1), for Fn == "quantile" only.
	Q float64
	// Where narrows this measure only. Nil applies the query's own filter alone.
	Where *Filter
}

// A Step is one funnel step.
type Step struct {
	// Event is the event name.
	Event string
	// Where narrows this step only.
	Where *Filter
}

// Output is the spec's `output`: deliver a file instead of rows.
type Output struct {
	// Filename is ONE path component. The engine joins it to storage.export_dir; it is never a
	// path, and never leaves that directory.
	Filename string
	// Format is csv, parquet or ndjson. Empty means infer from the filename extension.
	Format string
	// Compression is none, gzip or zstd. Empty means none.
	Compression string
	// Overwrite replaces an existing file instead of failing.
	Overwrite bool
}

var buckets = map[string]bool{
	"none": true, "minute": true, "five_minutes": true, "fifteen_minutes": true, "hour": true,
	"day": true, "week": true, "month": true, "quarter": true, "year": true,
}

var relativeUnits = map[string]int{
	"minutes": 525600, "hours": 8760, "days": 3650, "weeks": 520, "months": 120,
}

// reserved lists the result columns each analysis produces itself. A measure or group_by that
// takes one of these names would make the result ambiguous (semantics §12).
var reserved = map[string][]string{
	"aggregate": {"bucket"},
	"funnel":    {"step", "event", "identities", "conversion_from_start", "conversion_from_previous"},
	"retention": {"cohort", "offset", "cohort_size", "returned", "rate", "censored"},
	"threshold": {"window_start", "window_end", "breached", "first_breach_at", "peak", "peak_window_start", "peak_window_end"},
}

var limitBounds = map[string][2]int64{
	"timeout_ms":             {1, 3600000},
	"max_memory_mb":          {16, 65536},
	"max_rows_scanned":       {1, 100000000000},
	"max_result_rows":        {1, 10000000},
	"max_group_cardinality":  {1, 50000000},
	"max_distinct_states":    {1, 1000000000},
	"max_partitions_scanned": {1, 100000},
}

var measureFns = map[string]bool{
	"count": true, "sum": true, "avg": true, "min": true, "max": true,
	"count_distinct": true, "quantile": true,
}

// A Query builds one spec. It is a value: every method returns a copy, so a half-built query is
// safe to share and to reuse as a base.
//
// Errors are accumulated rather than returned at each step, the way a long chain stays readable;
// the first one surfaces from [Query.Spec], [Query.JSON] or [Query.Err].
type Query struct {
	kind   string
	report string
	source map[string]any

	window    map[string]any
	timeField string
	timezone  string
	weekStart string
	bucket    string

	events  []string
	filters []Filter
	selects []map[string]any
	groupBy []map[string]any
	orderBy []map[string]any
	limit   *int
	offset  *int

	limits map[string]any
	cache  map[string]any
	output map[string]any

	identity      string
	steps         []map[string]any
	withinSeconds *int
	mode          string

	cohortEvent  string
	returnEvent  string
	cohortBucket string
	offsets      []int
	offsetUnit   string

	windowSeconds  *int
	windowMode     string
	thresholdOp    string
	thresholdValue any

	err error
}

// New starts an aggregate query over the default event source.
func New() Query {
	return Query{kind: "aggregate", source: map[string]any{"kind": "events"}}
}

// OnLogs starts an aggregate query over a named log source configured by the operator. The name
// selects a configured source; it is never a path.
func OnLogs(name string) Query {
	q := New()
	return q.Logs(name)
}

// OnSource starts an aggregate query over a named source of any kind (events, logs, database).
// An empty name is omitted, which selects the kind's default source.
func OnSource(kind, name string) Query {
	q := New()
	switch kind {
	case "events", "logs", "database":
	default:
		return q.fail(specErrorf("unknown source kind %s: events, logs or database.", show(kind)))
	}
	source := map[string]any{"kind": kind}
	if name != "" {
		if err := checkName(name, "source"); err != nil {
			return q.fail(err)
		}
		source["name"] = name
	}
	q.source = source
	return q
}

// Funnel starts a funnel over 2 to 10 event names, in order.
func Funnel(events ...string) Query {
	steps := make([]Step, 0, len(events))
	for _, e := range events {
		steps = append(steps, Step{Event: e})
	}
	return FunnelSteps(steps...)
}

// FunnelSteps starts a funnel whose steps may carry their own filters.
func FunnelSteps(steps ...Step) Query {
	q := Query{kind: "funnel", source: map[string]any{"kind": "events"}, mode: "ordered"}
	if len(steps) < 2 || len(steps) > 10 {
		return q.fail(specErrorf("a funnel needs between 2 and 10 steps."))
	}
	nodes := make([]map[string]any, 0, len(steps))
	for _, step := range steps {
		if err := checkName(step.Event, "funnel step event"); err != nil {
			return q.fail(err)
		}
		node := map[string]any{"event": step.Event}
		if step.Where != nil {
			if step.Where.err != nil {
				return q.fail(step.Where.err)
			}
			node["filter"] = step.Where.Map()
		}
		nodes = append(nodes, node)
	}
	q.steps = nodes
	return q
}

// Retention starts a retention analysis over the cohort-forming event.
func Retention(cohortEvent string) Query {
	q := Query{kind: "retention", source: map[string]any{"kind": "events"}, offsetUnit: "day"}
	if err := checkName(cohortEvent, "cohort event"); err != nil {
		return q.fail(err)
	}
	q.cohortEvent = cohortEvent
	return q
}

// Err reports the first construction error, or nil.
func (q Query) Err() error { return q.err }

// ReportName returns the advisory report name, or "".
func (q Query) ReportName() string { return q.report }

func (q Query) clone() Query {
	c := q
	c.events = append([]string(nil), q.events...)
	c.filters = append([]Filter(nil), q.filters...)
	c.selects = append([]map[string]any(nil), q.selects...)
	c.groupBy = append([]map[string]any(nil), q.groupBy...)
	c.orderBy = append([]map[string]any(nil), q.orderBy...)
	c.steps = append([]map[string]any(nil), q.steps...)
	c.offsets = append([]int(nil), q.offsets...)
	if q.limits != nil {
		c.limits = make(map[string]any, len(q.limits))
		for k, v := range q.limits {
			c.limits[k] = v
		}
	}
	return c
}

// fail records the FIRST error and keeps it: a later, derived complaint about the same mistake
// would hide the one the caller can act on.
func (q Query) fail(err error) Query {
	c := q.clone()
	if c.err == nil {
		c.err = err
	}
	return c
}

func (q Query) requireKind(method string, kinds ...string) (Query, bool) {
	for _, k := range kinds {
		if q.kind == k {
			return q.clone(), true
		}
	}
	return q.fail(specErrorf("%s is not valid on a %s query.", method, q.kind)), false
}

// Named attaches the advisory `report` name. It is an identifier, so a kebab-case name is folded
// to snake_case: "daily-revenue" becomes "daily_revenue".
func (q Query) Named(report string) Query {
	identifier := make([]byte, 0, len(report))
	for i := 0; i < len(report); i++ {
		if report[i] == '-' {
			identifier = append(identifier, '_')
			continue
		}
		identifier = append(identifier, report[i])
	}
	if err := checkName(string(identifier), "report"); err != nil {
		return q.fail(err)
	}
	c := q.clone()
	c.report = string(identifier)
	return c
}

// Logs switches the query to a named log source. It cannot follow Events: a log source has no
// event names.
func (q Query) Logs(source string) Query {
	c, ok := q.requireKind("Logs", "aggregate", "threshold")
	if !ok {
		return c
	}
	if c.events != nil {
		return c.fail(specErrorf("Logs cannot follow Events: a log source has no event names (source_query_mismatch)."))
	}
	if err := checkName(source, "log source"); err != nil {
		return c.fail(err)
	}
	c.source = map[string]any{"kind": "logs", "name": source}
	return c
}

// Events matches 1 to 64 event names. Duplicates are dropped.
func (q Query) Events(names ...string) Query {
	c, ok := q.requireKind("Events", "aggregate", "threshold")
	if !ok {
		return c
	}
	if c.source["kind"] == "logs" {
		return c.fail(specErrorf("Events is not valid on a log source; logs have no event names (source_query_mismatch)."))
	}
	if len(names) == 0 || len(names) > 64 {
		return c.fail(specErrorf("Events needs between 1 and 64 event names."))
	}
	seen := map[string]bool{}
	unique := make([]string, 0, len(names))
	for _, name := range names {
		if err := checkName(name, "event"); err != nil {
			return c.fail(err)
		}
		if seen[name] {
			continue
		}
		seen[name] = true
		unique = append(unique, name)
	}
	c.events = unique
	return c
}

// Where adds a filter, AND-ed with any earlier one.
func (q Query) Where(f Filter) Query {
	if f.err != nil {
		return q.fail(f.err)
	}
	c := q.clone()
	c.filters = append(c.filters, f)
	return c
}

// WhereEq is Where(Eq(field, value)).
func (q Query) WhereEq(field string, value any) Query { return q.Where(Eq(field, value)) }

// WhereCmp is Where(Cmp(field, op, value)).
func (q Query) WhereCmp(field, op string, value any) Query {
	return q.Where(Cmp(field, op, value))
}

// Select adds measures. An aggregate allows at most 16.
func (q Query) Select(measures ...Measure) Query {
	c := q
	for _, m := range measures {
		c = c.measure(m)
	}
	return c
}

func (q Query) measure(m Measure) Query {
	c, ok := q.requireKind(m.Fn, "aggregate", "threshold")
	if !ok {
		return c
	}
	if !measureFns[m.Fn] {
		return c.fail(specErrorf("unknown measure function %s.", show(m.Fn)))
	}
	if (m.Fn == "count") != (m.Field == "") {
		if m.Fn == "count" {
			return c.fail(specErrorf("count takes no field; use count_distinct for a field."))
		}
		return c.fail(specErrorf("%s needs a field.", m.Fn))
	}
	as := m.As
	if as == "" {
		as = m.Field + "_" + m.Fn
	}
	if err := checkName(as, "measure alias"); err != nil {
		return c.fail(err)
	}
	node := map[string]any{"as": as, "fn": m.Fn}
	if m.Field != "" {
		if err := checkName(m.Field, "field"); err != nil {
			return c.fail(err)
		}
		node["field"] = m.Field
	}
	if m.Fn == "quantile" {
		if !(m.Q > 0 && m.Q < 1) {
			return c.fail(specErrorf("a quantile q must be strictly between 0 and 1."))
		}
		node["q"] = m.Q
	} else if m.Q != 0 {
		return c.fail(specErrorf("q applies to the quantile measure only."))
	}
	if m.Where != nil {
		if m.Where.err != nil {
			return c.fail(m.Where.err)
		}
		node["filter"] = m.Where.Map()
	}
	c.selects = append(c.selects, node)
	return c
}

// Count adds a row count under the given output name.
func (q Query) Count(as string) Query { return q.Select(Measure{As: as, Fn: "count"}) }

// Sum adds an exact sum. A money field stays in integer minor units end to end; no f64 ever
// touches it (decision D3).
func (q Query) Sum(field, as string) Query {
	return q.Select(Measure{As: as, Fn: "sum", Field: field})
}

// Avg adds a mean.
func (q Query) Avg(field, as string) Query {
	return q.Select(Measure{As: as, Fn: "avg", Field: field})
}

// Min adds a minimum.
func (q Query) Min(field, as string) Query {
	return q.Select(Measure{As: as, Fn: "min", Field: field})
}

// Max adds a maximum.
func (q Query) Max(field, as string) Query {
	return q.Select(Measure{As: as, Fn: "max", Field: field})
}

// CountDistinct adds an exact distinct count.
func (q Query) CountDistinct(field, as string) Query {
	return q.Select(Measure{As: as, Fn: "count_distinct", Field: field})
}

// Quantile adds an R-7 quantile (decision D1): q in (0,1).
func (q Query) Quantile(field string, quantile float64, as string) Query {
	return q.Select(Measure{As: as, Fn: "quantile", Field: field, Q: quantile})
}

// GroupBy groups by a field under its own name.
func (q Query) GroupBy(field string) Query { return q.GroupByAs(field, "") }

// GroupByAs groups by a field under a different output name.
func (q Query) GroupByAs(field, as string) Query {
	c, ok := q.requireKind("GroupBy", "aggregate", "funnel", "threshold")
	if !ok {
		return c
	}
	if err := checkName(field, "field"); err != nil {
		return c.fail(err)
	}
	dimension := map[string]any{"field": field}
	if as != "" {
		if err := checkName(as, "output column"); err != nil {
			return c.fail(err)
		}
		dimension["as"] = as
	}
	c.groupBy = append(c.groupBy, dimension)
	return c
}

// OrderBy orders by an output name, "asc" or "desc".
func (q Query) OrderBy(key, dir string) Query { return q.OrderByNulls(key, dir, "") }

// OrderByNulls orders by an output name and says where nulls go ("first" or "last").
func (q Query) OrderByNulls(key, dir, nulls string) Query {
	c, ok := q.requireKind("OrderBy", "aggregate", "threshold")
	if !ok {
		return c
	}
	if dir != "asc" && dir != "desc" {
		return c.fail(specErrorf("OrderBy direction must be \"asc\" or \"desc\"."))
	}
	if err := checkName(key, "order key"); err != nil {
		return c.fail(err)
	}
	item := map[string]any{"key": key, "dir": dir}
	if nulls != "" {
		if nulls != "first" && nulls != "last" {
			return c.fail(specErrorf("OrderBy nulls must be \"first\" or \"last\"."))
		}
		item["nulls"] = nulls
	}
	c.orderBy = append(c.orderBy, item)
	return c
}

// Limit caps the returned rows (1 to 1000000). The engine's own max_result_rows still applies.
func (q Query) Limit(rows int) Query {
	c, ok := q.requireKind("Limit", "aggregate", "threshold")
	if !ok {
		return c
	}
	if rows < 1 || rows > 1000000 {
		return c.fail(specErrorf("limit must be between 1 and 1000000."))
	}
	c.limit = &rows
	return c
}

// Offset skips rows. It is only meaningful with a deterministic order.
func (q Query) Offset(rows int) Query {
	c, ok := q.requireKind("Offset", "aggregate", "threshold")
	if !ok {
		return c
	}
	if rows < 0 || rows > 1000000 {
		return c.fail(specErrorf("offset must be between 0 and 1000000."))
	}
	c.offset = &rows
	return c
}

// Between sets an absolute window from two RFC 3339 timestamps.
func (q Query) Between(from, to string) Query {
	c := q.clone()
	for _, ts := range []string{from, to} {
		if _, err := time.Parse(time.RFC3339, ts); err != nil {
			return c.fail(specErrorf("%s is not an RFC 3339 timestamp (e.g. 2026-12-04T00:00:00Z).", show(ts)))
		}
	}
	if from >= to {
		return c.fail(specErrorf("a window needs from < to."))
	}
	c.window = map[string]any{"from": from, "to": to}
	return c
}

// BetweenTime sets an absolute window from two instants, written in UTC.
func (q Query) BetweenTime(from, to time.Time) Query {
	return q.Between(from.UTC().Format(time.RFC3339), to.UTC().Format(time.RFC3339))
}

// LastMinutes sets a relative window. No arithmetic happens here: the unit and count travel to
// the core untouched, which resolves them and reports the result in meta.effective_window
// (decision A3). An adapter that subtracted a duration itself would be a second clock.
func (q Query) LastMinutes(n int) Query { return q.last("minutes", n) }

// LastHours sets a relative window in hours.
func (q Query) LastHours(n int) Query { return q.last("hours", n) }

// LastDays sets a relative window in days.
func (q Query) LastDays(n int) Query { return q.last("days", n) }

// LastWeeks sets a relative window in weeks.
func (q Query) LastWeeks(n int) Query { return q.last("weeks", n) }

// LastMonths sets a relative window in months.
func (q Query) LastMonths(n int) Query { return q.last("months", n) }

func (q Query) last(unit string, n int) Query {
	c := q.clone()
	max := relativeUnits[unit]
	if n < 1 || n > max {
		return c.fail(specErrorf("last %s must be between 1 and %d.", unit, max))
	}
	c.window = map[string]any{"last": map[string]any{unit: n}}
	return c
}

// TimeField names the timestamp field to window on.
func (q Query) TimeField(field string) Query {
	if err := checkName(field, "time field"); err != nil {
		return q.fail(err)
	}
	c := q.clone()
	c.timeField = field
	return c
}

// Timezone sets the zone buckets are cut in. The engine reports the tzdata version it used.
func (q Query) Timezone(zone string) Query {
	c := q.clone()
	if zone == "" {
		return c.fail(specErrorf("a timezone cannot be empty."))
	}
	c.timezone = zone
	return c
}

// WeekStart sets the first day of a week bucket ("monday" or "sunday").
func (q Query) WeekStart(day string) Query {
	c := q.clone()
	if day != "monday" && day != "sunday" {
		return c.fail(specErrorf("week start must be \"monday\" or \"sunday\"."))
	}
	c.weekStart = day
	return c
}

// Bucket sets the time bucket for an aggregate, or the cohort grain for a retention query. A
// funnel or threshold has no bucket and refuses one.
func (q Query) Bucket(bucket string) Query {
	c := q.clone()
	if !buckets[bucket] {
		return c.fail(specErrorf("unknown bucket %s.", show(bucket)))
	}
	switch c.kind {
	case "aggregate":
		c.bucket = bucket
		return c
	case "retention":
		if bucket != "day" && bucket != "week" && bucket != "month" {
			return c.fail(specErrorf("a retention cohort bucket is day, week or month."))
		}
		c.cohortBucket = bucket
		return c
	default:
		return c.fail(specErrorf("a %s query has no time bucket (time.bucket stays \"none\").", c.kind))
	}
}

// Minutely buckets by minute.
func (q Query) Minutely() Query { return q.Bucket("minute") }

// Hourly buckets by hour.
func (q Query) Hourly() Query { return q.Bucket("hour") }

// Daily buckets by day.
func (q Query) Daily() Query { return q.Bucket("day") }

// Weekly buckets by week.
func (q Query) Weekly() Query { return q.Bucket("week") }

// Monthly buckets by month.
func (q Query) Monthly() Query { return q.Bucket("month") }

// Quarterly buckets by quarter.
func (q Query) Quarterly() Query { return q.Bucket("quarter") }

// Yearly buckets by year.
func (q Query) Yearly() Query { return q.Bucket("year") }

// Identity names the field identifying an actor across funnel steps, or a cohort member.
func (q Query) Identity(field string) Query {
	c, ok := q.requireKind("Identity", "funnel", "retention")
	if !ok {
		return c
	}
	if err := checkName(field, "identity"); err != nil {
		return c.fail(err)
	}
	c.identity = field
	return c
}

// Within sets the funnel's time budget from the first step to the last, in the closed duration
// grammar ("1 day", "90 minutes").
func (q Query) Within(duration string) Query {
	c, ok := q.requireKind("Within", "funnel")
	if !ok {
		return c
	}
	seconds, err := ParseDuration(duration)
	if err != nil {
		return c.fail(err)
	}
	c.withinSeconds = &seconds
	return c
}

// AnyOrder lets funnel steps occur in any order.
func (q Query) AnyOrder() Query {
	c, ok := q.requireKind("AnyOrder", "funnel")
	if !ok {
		return c
	}
	c.mode = "any_order"
	return c
}

// Ordered requires funnel steps in order. This is the default.
func (q Query) Ordered() Query {
	c, ok := q.requireKind("Ordered", "funnel")
	if !ok {
		return c
	}
	c.mode = "ordered"
	return c
}

// ReturnEvent sets the event counted as a return. Omitted, the cohort event counts.
func (q Query) ReturnEvent(event string) Query {
	c, ok := q.requireKind("ReturnEvent", "retention")
	if !ok {
		return c
	}
	if err := checkName(event, "return event"); err != nil {
		return c.fail(err)
	}
	c.returnEvent = event
	return c
}

// Days sets retention offsets in days.
func (q Query) Days(offsets ...int) Query { return q.setOffsets(offsets, "day") }

// Weeks sets retention offsets in weeks.
func (q Query) Weeks(offsets ...int) Query { return q.setOffsets(offsets, "week") }

// Months sets retention offsets in months.
func (q Query) Months(offsets ...int) Query { return q.setOffsets(offsets, "month") }

func (q Query) setOffsets(offsets []int, unit string) Query {
	c, ok := q.requireKind(unit+"s", "retention")
	if !ok {
		return c
	}
	if len(offsets) == 0 || len(offsets) > 24 {
		return c.fail(specErrorf("retention needs between 1 and 24 offsets."))
	}
	seen := map[int]bool{}
	for _, o := range offsets {
		if o < 0 || o > 365 {
			return c.fail(specErrorf("each retention offset is an integer from 0 to 365."))
		}
		if seen[o] {
			return c.fail(specErrorf("retention offsets must be unique."))
		}
		seen[o] = true
	}
	c.offsets = append([]int(nil), offsets...)
	c.offsetUnit = unit
	return c
}

// Threshold turns the query into a threshold analysis and sets the comparison the measure must
// satisfy to count as a breach. op is one of gte, gt, lte, lt, or the symbols >=, >, <=, <.
func (q Query) Threshold(value any, op string) Query {
	c, ok := q.requireKind("Threshold", "aggregate", "threshold")
	if !ok {
		return c
	}
	if mapped, ok := opSymbols[op]; ok {
		op = mapped
	}
	switch op {
	case "gte", "gt", "lte", "lt":
	default:
		return c.fail(specErrorf("a threshold op is gte, gt, lte or lt."))
	}
	v, err := scalar(value)
	if err != nil {
		return c.fail(err)
	}
	switch v.(type) {
	case int64, float64:
	default:
		return c.fail(specErrorf("a threshold value must be a number."))
	}
	c.kind = "threshold"
	c.thresholdOp = op
	c.thresholdValue = v
	return c
}

// PerSeconds sets the threshold window in seconds (1 second to 24 hours).
func (q Query) PerSeconds(seconds int) Query { return q.thresholdWindow(seconds) }

// PerMinutes sets the threshold window in minutes.
func (q Query) PerMinutes(minutes int) Query { return q.thresholdWindow(minutes * 60) }

// PerHours sets the threshold window in hours.
func (q Query) PerHours(hours int) Query { return q.thresholdWindow(hours * 3600) }

func (q Query) thresholdWindow(seconds int) Query {
	c, ok := q.requireKind("a threshold window", "aggregate", "threshold")
	if !ok {
		return c
	}
	if seconds < 1 || seconds > 86400 {
		return c.fail(specErrorf("a threshold window must be between 1 second and 24 hours."))
	}
	c.kind = "threshold"
	c.windowSeconds = &seconds
	return c
}

// Sliding evaluates the threshold over a sliding window, so 19-per-window pacing cannot evade a
// 20-per-window threshold. v1 supports count and sum only (decision A9).
func (q Query) Sliding() Query {
	c, ok := q.requireKind("Sliding", "aggregate", "threshold")
	if !ok {
		return c
	}
	c.kind = "threshold"
	c.windowMode = "sliding"
	return c
}

// Tumbling evaluates the threshold over fixed windows. This is the default.
func (q Query) Tumbling() Query {
	c, ok := q.requireKind("Tumbling", "aggregate", "threshold")
	if !ok {
		return c
	}
	c.kind = "threshold"
	c.windowMode = "tumbling"
	return c
}

// WithLimits lowers a per-query resource ceiling. A caller may only LOWER what the operator
// configured: the engine takes the minimum of the two, so this can never raise a limit.
func (q Query) WithLimits(limits map[string]int64) Query {
	c := q.clone()
	if c.limits == nil {
		c.limits = map[string]any{}
	}
	for key, value := range limits {
		bounds, ok := limitBounds[key]
		if !ok {
			return c.fail(specErrorf("unknown limit %s.", show(key)))
		}
		if value < bounds[0] || value > bounds[1] {
			return c.fail(specErrorf("limit %s must be between %d and %d.", key, bounds[0], bounds[1]))
		}
		c.limits[key] = value
	}
	return c
}

// Cached asks the engine to cache this answer for ttl seconds. The engine owns the cache key: it
// hashes the RESOLVED window, which no adapter can compute (decision A8).
func (q Query) Cached(ttlSeconds int) Query { return q.cached(ttlSeconds, false) }

// CachedRefresh bypasses a stored entry and rewrites it.
func (q Query) CachedRefresh(ttlSeconds int) Query { return q.cached(ttlSeconds, true) }

func (q Query) cached(ttl int, refresh bool) Query {
	c := q.clone()
	if ttl < 1 || ttl > 2592000 {
		return c.fail(specErrorf("a cache ttl must be between 1 and 2592000 seconds."))
	}
	c.cache = map[string]any{"ttl_seconds": ttl}
	if refresh {
		c.cache["refresh"] = true
	}
	return c
}

// ExportAs delivers the result as a file, with the format read from the extension.
func (q Query) ExportAs(filename string) Query { return q.Export(Output{Filename: filename}) }

// Export delivers the result as a file in the configured export directory.
func (q Query) Export(output Output) Query {
	c := q.clone()
	if !validFilename(output.Filename) {
		return c.fail(specErrorf(
			"an export filename must be a single path component matching " +
				"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$ with no \"..\". It is never a path.",
		))
	}
	format := output.Format
	if format == "" {
		format = extension(output.Filename)
	}
	switch format {
	case "csv", "parquet", "ndjson":
	default:
		return c.fail(specErrorf("an export format is csv, parquet or ndjson (set Format when the extension does not say)."))
	}
	compression := output.Compression
	if compression == "" {
		compression = "none"
	}
	switch compression {
	case "none", "gzip", "zstd":
	default:
		return c.fail(specErrorf("export compression is none, gzip or zstd."))
	}
	c.output = map[string]any{"format": format, "filename": output.Filename}
	if compression != "none" {
		c.output["compression"] = compression
	}
	if output.Overwrite {
		c.output["overwrite"] = true
	}
	return c
}

var filenamePattern = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`)

func validFilename(name string) bool {
	return filenamePattern.MatchString(name) && !strings.Contains(name, "..")
}

func extension(name string) string {
	dot := strings.LastIndexByte(name, '.')
	if dot < 0 {
		return ""
	}
	return strings.ToLower(name[dot+1:])
}

// Spec returns the spec as the JSON document the engine validates, or the first construction
// error. The engine re-validates everything here against the closed schema.
func (q Query) Spec() (map[string]any, error) {
	if q.err != nil {
		return nil, q.err
	}
	spec := map[string]any{"spec_version": SpecVersion}
	if q.report != "" {
		spec["report"] = q.report
	}
	spec["source"] = q.source

	timeSpec, err := q.timeSpec()
	if err != nil {
		return nil, err
	}
	spec["time"] = timeSpec

	query, err := q.querySpec()
	if err != nil {
		return nil, err
	}
	spec["query"] = query

	if len(q.limits) > 0 {
		spec["limits"] = q.limits
	}
	if q.output != nil {
		spec["output"] = q.output
	}
	if q.cache != nil {
		spec["cache"] = q.cache
	}
	return spec, nil
}

// JSON returns the spec encoded exactly as it goes on the wire: HTML escaping off, so a string
// the caller wrote arrives as the same bytes the schema was checked against.
func (q Query) JSON() ([]byte, error) {
	spec, err := q.Spec()
	if err != nil {
		return nil, err
	}
	var buf bytes.Buffer
	encoder := json.NewEncoder(&buf)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(spec); err != nil {
		return nil, specErrorf("the spec cannot be encoded as JSON: %v", err)
	}
	return bytes.TrimRight(buf.Bytes(), "\n"), nil
}

func (q Query) timeSpec() (map[string]any, error) {
	if q.window == nil {
		return nil, specErrorf("a query needs a time window: call Between or LastDays/LastHours/....")
	}
	out := map[string]any{}
	if q.timeField != "" {
		out["field"] = q.timeField
	}
	for k, v := range q.window {
		out[k] = v
	}
	if q.bucket != "" {
		out["bucket"] = q.bucket
	}
	// A bucket needs a zone to be unambiguous. The spec's own default is UTC; it is written
	// explicitly so the document says which zone the numbers were cut in.
	timezone := q.timezone
	if timezone == "" && q.bucket != "" {
		timezone = "UTC"
	}
	if timezone != "" {
		out["timezone"] = timezone
	}
	if q.weekStart != "" {
		out["week_start"] = q.weekStart
	}
	return out, nil
}

func (q Query) querySpec() (map[string]any, error) {
	switch q.kind {
	case "aggregate":
		return q.aggregateSpec()
	case "funnel":
		return q.funnelSpec()
	case "retention":
		return q.retentionSpec()
	case "threshold":
		return q.thresholdSpec()
	default:
		return nil, specErrorf("unknown query kind %s.", show(q.kind))
	}
}

func (q Query) combinedFilter() map[string]any {
	switch len(q.filters) {
	case 0:
		return nil
	case 1:
		return q.filters[0].Map()
	default:
		return All(q.filters...).Map()
	}
}

// checkOutputNames enforces output-name uniqueness and the reserved-column rules (semantics §12)
// before the spec is sent, because a collision makes a RESULT ambiguous rather than a spec
// invalid, and that is far harder to debug from the far side.
func (q Query) checkOutputNames() error {
	names := make([]string, 0, len(q.selects)+len(q.groupBy))
	for _, m := range q.selects {
		names = append(names, m["as"].(string))
	}
	for _, d := range q.groupBy {
		if as, ok := d["as"].(string); ok {
			names = append(names, as)
			continue
		}
		names = append(names, d["field"].(string))
	}
	// An unbucketed aggregate produces no `bucket` column, so that name is free there.
	bucketed := q.kind != "aggregate" || (q.bucket != "" && q.bucket != "none")
	seen := make(map[string]bool, len(names))
	for _, name := range names {
		if bucketed {
			for _, r := range reserved[q.kind] {
				if name == r {
					return specErrorf("output name %q collides with a reserved %s result column.", name, q.kind)
				}
			}
		}
		if seen[name] {
			return specErrorf("measure and group_by output names must be unique; %q is used twice.", name)
		}
		seen[name] = true
	}
	return nil
}

func (q Query) aggregateSpec() (map[string]any, error) {
	if len(q.selects) == 0 {
		return nil, specErrorf("an aggregate query needs at least one measure: Count, Sum, CountDistinct, Avg, Min, Max or Quantile.")
	}
	if len(q.selects) > 16 || len(q.groupBy) > 8 || len(q.orderBy) > 4 {
		return nil, specErrorf("an aggregate allows at most 16 measures, 8 group_by columns and 4 order_by keys.")
	}
	if err := q.checkOutputNames(); err != nil {
		return nil, err
	}
	out := map[string]any{"kind": "aggregate"}
	if q.events != nil {
		out["events"] = q.events
	}
	if filter := q.combinedFilter(); filter != nil {
		out["filter"] = filter
	}
	out["select"] = q.selects
	if len(q.groupBy) > 0 {
		out["group_by"] = q.groupBy
	}
	if len(q.orderBy) > 0 {
		out["order_by"] = q.orderBy
	}
	if q.limit != nil {
		out["limit"] = *q.limit
	}
	if q.offset != nil {
		out["offset"] = *q.offset
	}
	return out, nil
}

func (q Query) funnelSpec() (map[string]any, error) {
	if q.identity == "" || q.withinSeconds == nil {
		return nil, specErrorf("a funnel needs Identity and Within.")
	}
	if len(q.groupBy) > 4 {
		return nil, specErrorf("a funnel allows at most 4 group_by columns.")
	}
	if err := q.checkOutputNames(); err != nil {
		return nil, err
	}
	out := map[string]any{
		"kind":           "funnel",
		"steps":          q.steps,
		"identity":       q.identity,
		"within_seconds": *q.withinSeconds,
		"mode":           q.mode,
	}
	if filter := q.combinedFilter(); filter != nil {
		out["filter"] = filter
	}
	if len(q.groupBy) > 0 {
		out["group_by"] = q.groupBy
	}
	return out, nil
}

func (q Query) retentionSpec() (map[string]any, error) {
	if q.identity == "" {
		return nil, specErrorf("a retention query needs Identity.")
	}
	if q.cohortBucket == "" {
		return nil, specErrorf("a retention query needs a cohort grain: Daily, Weekly or Monthly.")
	}
	if len(q.offsets) == 0 {
		return nil, specErrorf("a retention query needs offsets: Days, Weeks or Months.")
	}
	out := map[string]any{"kind": "retention", "cohort_event": q.cohortEvent}
	if q.returnEvent != "" {
		out["return_event"] = q.returnEvent
	}
	out["identity"] = q.identity
	out["cohort_bucket"] = q.cohortBucket
	out["offsets"] = q.offsets
	out["offset_unit"] = q.offsetUnit
	if filter := q.combinedFilter(); filter != nil {
		out["filter"] = filter
	}
	return out, nil
}

func (q Query) thresholdSpec() (map[string]any, error) {
	if len(q.selects) != 1 {
		return nil, specErrorf("a threshold query takes exactly one measure.")
	}
	if q.windowSeconds == nil {
		return nil, specErrorf("a threshold query needs a window: PerSeconds, PerMinutes or PerHours.")
	}
	if len(q.groupBy) > 4 {
		return nil, specErrorf("a threshold allows at most 4 group_by columns.")
	}
	if q.thresholdValue == nil || q.thresholdOp == "" {
		return nil, specErrorf("a threshold query needs Threshold(value, op).")
	}
	sliding := q.windowMode == "sliding"
	if sliding {
		fn := q.selects[0]["fn"].(string)
		if fn != "count" && fn != "sum" {
			return nil, specErrorf("sliding windows support only the count and sum measures in v1 (decision A9).")
		}
	}
	if err := q.checkOutputNames(); err != nil {
		return nil, err
	}
	out := map[string]any{"kind": "threshold"}
	if q.events != nil {
		out["events"] = q.events
	}
	if filter := q.combinedFilter(); filter != nil {
		out["filter"] = filter
	}
	out["measure"] = q.selects[0]
	if len(q.groupBy) > 0 {
		out["group_by"] = q.groupBy
	}
	out["window_seconds"] = *q.windowSeconds
	if sliding {
		out["window_mode"] = "sliding"
	}
	out["op"] = q.thresholdOp
	out["value"] = q.thresholdValue
	if len(q.orderBy) > 0 {
		out["order_by"] = q.orderBy
	}
	if q.limit != nil {
		out["limit"] = *q.limit
	}
	return out, nil
}
