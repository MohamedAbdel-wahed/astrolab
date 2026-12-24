package astrolab

import (
	"cmp"
	"math"
	"strconv"
	"strings"
	"time"
)

// Numbers, money and times as people read them, in the words of the PHP dashboard.

// The layouts of an instant: with seconds, without, and the date alone.
const (
	layoutSecond = "2 Jan 2006, 15:04:05"
	layoutMinute = "2 Jan 2006, 15:04"
	layoutDate   = "2 Jan 2006"
)

// label writes `signup_completed` and `daily-revenue` as words.
func label(name string) string {
	words := strings.TrimSpace(strings.NewReplacer("_", " ", "-", " ", ".", " ").Replace(name))
	if words == "" || words[0] < 'a' || words[0] > 'z' {
		return words
	}
	return string(words[0]-'a'+'A') + words[1:]
}

// group puts a comma between the thousands of a decimal number.
func group(decimal string) string {
	sign := ""
	if rest, negative := strings.CutPrefix(decimal, "-"); negative {
		sign, decimal = "-", rest
	}
	whole, fraction, hasFraction := strings.Cut(decimal, ".")
	var out strings.Builder
	out.WriteString(sign)
	for i, digit := range whole {
		if i > 0 && (len(whole)-i)%3 == 0 {
			out.WriteByte(',')
		}
		out.WriteRune(digit)
	}
	if hasFraction {
		out.WriteString("." + fraction)
	}
	return out.String()
}

// fixed writes value with places decimals, a half going away from zero.
func fixed(value float64, places int) string {
	power := math.Pow10(places)
	if scaled := value * power; !math.IsInf(scaled, 0) {
		value = math.Round(scaled) / power
	}
	if value == 0 {
		value = 0 // no "-0"
	}
	return strconv.FormatFloat(value, 'f', places, 64)
}

func formatInt(value int64) string { return group(strconv.FormatInt(value, 10)) }

func formatFloat(value float64) string {
	places := 3
	if math.Abs(value) >= 100 {
		places = 1
	}
	text := group(fixed(value, places))
	if strings.Contains(text, ".") {
		text = strings.TrimRight(strings.TrimRight(text, "0"), ".")
	}
	return text
}

// formatMoney writes minor units at their scale. Whole minor units (int64) never pass through a
// float; an average is one already.
func formatMoney(minor any, currency string, scale int) string {
	var text string
	switch v := minor.(type) {
	case int64:
		text, _ = Column{Type: "money", Scale: scale}.FormatMinor(v)
	case float64:
		text = fixed(v/math.Pow10(scale), scale)
	}
	return group(text) + " " + currency
}

func formatPercent(ratio float64) string {
	return strings.TrimSuffix(fixed(ratio*100, 1), ".0") + "%"
}

// parseInstant reads the engine's RFC 3339. An unreadable one is the zero time.
func parseInstant(instant string) (time.Time, bool) {
	at, err := time.Parse(time.RFC3339, instant)
	return at, err == nil
}

// formatTime writes an instant in the zone. One that cannot be read is shown as it came.
func formatTime(instant string, zone *time.Location, layout string) string {
	at, ok := parseInstant(instant)
	if !ok {
		return instant
	}
	return at.In(zone).Format(layout)
}

// ago says how long before now an instant was, as Carbon's diffForHumans does.
func ago(at, now time.Time) string {
	elapsed := now.Sub(at)
	suffix := " ago"
	if elapsed < 0 {
		elapsed, suffix = -elapsed, " from now"
	}
	seconds := int64(elapsed / time.Second)
	count, unit := seconds, "second"
	for _, step := range []struct {
		size int64
		name string
	}{{60, "minute"}, {3600, "hour"}, {86400, "day"}, {7 * 86400, "week"}, {30 * 86400, "month"}, {365 * 86400, "year"}} {
		if seconds >= step.size {
			count, unit = seconds/step.size, step.name
		}
	}
	count = cmp.Or(count, 1)
	if count != 1 {
		unit += "s"
	}
	return strconv.FormatInt(count, 10) + " " + unit + suffix
}
