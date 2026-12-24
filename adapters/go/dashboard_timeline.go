package astrolab

import (
	"slices"
	"time"
)

// The time axis of a chart. The engine returns only the buckets that have rows; a chart that left
// the others out would draw a quiet week as if it had not happened.

const maxPoints = 750

// timeline is every bucket of the window, in order, in the zone. The rows' own buckets if the
// window cannot be filled in.
func timeline(present []string, bucket string, zone *time.Location, window *Window) []time.Time {
	var rows []time.Time
	for _, instant := range present {
		if at, ok := parseInstant(instant); ok {
			rows = append(rows, at.In(zone))
		}
	}
	slices.SortFunc(rows, time.Time.Compare)
	rows = slices.CompactFunc(rows, time.Time.Equal)
	if len(rows) == 0 || window == nil {
		return rows
	}
	from, fromOK := parseInstant(window.From)
	to, toOK := parseInstant(window.To)
	if !fromOK || !toOK {
		return rows
	}

	points := []time.Time{rows[0]}
	// The first bucket can begin before the window does.
	for n := 1; points[0].After(from); n++ {
		points = slices.Insert(points, 0, bucketStep(rows[0], bucket, -n))
		if len(points) > maxPoints {
			return rows
		}
	}
	for n := 1; ; n++ {
		next := bucketStep(rows[0], bucket, n)
		if !next.Before(to) {
			break
		}
		points = append(points, next)
		if len(points) > maxPoints {
			return rows
		}
	}

	// Every row must have its place. If one does not, the rows are right and this is wrong.
	known := make(map[int64]bool, len(points))
	for _, at := range points {
		known[at.Unix()] = true
	}
	for _, row := range rows {
		if !known[row.Unix()] {
			return rows
		}
	}
	return points
}

// bucketStep is n buckets from at.
func bucketStep(at time.Time, bucket string, n int) time.Time {
	switch bucket {
	// Real time, so an hour that a clock change skips or repeats is neither lost nor doubled.
	case "minute":
		return at.Add(time.Duration(n) * time.Minute)
	case "five_minutes":
		return at.Add(time.Duration(5*n) * time.Minute)
	case "fifteen_minutes":
		return at.Add(time.Duration(15*n) * time.Minute)
	case "hour":
		return at.Add(time.Duration(n) * time.Hour)
	case "week":
		return onCalendar(at, 0, 7*n)
	case "month":
		return onCalendar(at, n, 0)
	case "quarter":
		return onCalendar(at, 3*n, 0)
	case "year":
		return onCalendar(at, 12*n, 0)
	}
	return onCalendar(at, 0, n)
}

// onCalendar keeps the wall clock and moves the date. A month without the day ends on its last.
// A wall time that a clock change skips is the first one after it: Cairo has days that begin
// at 01:00.
func onCalendar(at time.Time, months, days int) time.Time {
	year, month, day := at.Date()
	if months != 0 {
		first := time.Date(year, month+time.Month(months), 1, 0, 0, 0, 0, time.UTC)
		year, month = first.Year(), first.Month()
		day = min(day, first.AddDate(0, 1, -1).Day())
	}
	hour, minute, second := at.Clock()
	wanted := time.Date(year, month, day+days, hour, minute, second, 0, time.UTC)
	got := time.Date(year, month, day+days, hour, minute, second, 0, at.Location())
	gotWall := time.Date(got.Year(), got.Month(), got.Day(), got.Hour(), got.Minute(), got.Second(), 0, time.UTC)
	if behind := wanted.Sub(gotWall); behind > 0 {
		got = got.Add(behind)
	}
	return got
}

func bucketLabel(at time.Time, bucket string) string {
	switch bucket {
	case "minute", "five_minutes", "fifteen_minutes", "hour":
		return at.Format("15:04")
	case "month", "quarter":
		return at.Format("Jan 2006")
	case "year":
		return at.Format("2006")
	}
	return at.Format("2 Jan")
}

func bucketLongLabel(at time.Time, bucket string) string {
	switch bucket {
	case "minute", "five_minutes", "fifteen_minutes", "hour":
		return at.Format("Mon 2 Jan, 15:04")
	case "month", "quarter":
		return at.Format("January 2006")
	case "year":
		return at.Format("2006")
	}
	return at.Format("Mon 2 Jan 2006")
}
