// Package astrolab builds Astrolab query specs from Go.
//
// It contains no query engine. A [Query] produces the JSON document spec/v1/astrolab-spec-1.0.json
// describes, which the engine validates again on arrival: this package's checks exist so a
// mistake costs microseconds instead of a round trip, never so the engine can trust its caller
// (Principle II — neither validator trusts the other).
//
// The operator set is closed. There is no expression, no raw predicate, no regex and no string
// interpolation anywhere in a spec, so a value from a request body cannot become syntax.
package astrolab

import (
	"fmt"
	"regexp"
	"strconv"
	"strings"
	"unicode/utf8"
)

// SpecVersion is the only wire version this package writes.
const SpecVersion = "1.0"

// CodeSpecInvalid is the engine error code every local validation failure reports, so a caller
// handles a locally-caught mistake exactly as it handles the engine's own rejection.
const CodeSpecInvalid = "spec_invalid"

// SpecError is a spec that was refused before it was sent.
type SpecError struct {
	// Code is the engine error code this failure corresponds to.
	Code string
	// Message says what is wrong, and never contains a value the engine has not seen.
	Message string
}

func (e *SpecError) Error() string { return e.Message }

func specErrorf(format string, args ...any) *SpecError {
	return &SpecError{Code: CodeSpecInvalid, Message: fmt.Sprintf(format, args...)}
}

// identifier is the schema's `identifier` production.
var identifier = regexp.MustCompile(`^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$`)

// ValidName reports whether name is a legal spec identifier: the schema's pattern plus the two
// rules the core adds on top (semantics §12) — no empty dotted segment and no trailing dot.
func ValidName(name string) bool {
	return identifier.MatchString(name) &&
		!strings.Contains(name, "..") &&
		!strings.HasSuffix(name, ".")
}

func checkName(name, what string) error {
	if ValidName(name) {
		return nil
	}
	return specErrorf(
		"invalid %s name %s: names must match ^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$ with no empty dotted "+
			"segment. No spaces, quotes, operators or wildcards are ever accepted.",
		what, show(name),
	)
}

// show renders an untrusted string for an error message: printable, length-capped, quoted.
func show(s string) string {
	if !utf8.ValidString(s) {
		return "(invalid UTF-8)"
	}
	runes := []rune(s)
	if len(runes) > 40 {
		return strconv.Quote(string(runes[:40])) + "..."
	}
	return strconv.Quote(s)
}

var durationGrammar = regexp.MustCompile(`^(\d{1,6}) (second|minute|hour|day|week)s?$`)

var durationUnits = map[string]int{
	"second": 1, "minute": 60, "hour": 3600, "day": 86400, "week": 604800,
}

// ParseDuration reads the closed duration grammar `<n> <unit>` ("1 day", "90 minutes") into
// seconds. It is deliberately not a general date parser: anything else is an error.
func ParseDuration(d string) (int, error) {
	m := durationGrammar.FindStringSubmatch(d)
	if m == nil {
		return 0, specErrorf(
			"invalid duration %s. Use \"<n> <unit>\" with unit second|minute|hour|day|week "+
				"(optionally plural), e.g. \"1 day\" or \"90 minutes\". This is not a date parser.",
			show(d),
		)
	}
	n, err := strconv.Atoi(m[1])
	if err != nil { // unreachable: the grammar allows at most six digits
		return 0, specErrorf("invalid duration %s.", show(d))
	}
	seconds := n * durationUnits[m[2]]
	if seconds < 1 || seconds > 2592000 {
		return 0, specErrorf("a duration must be between 1 second and 30 days.")
	}
	return seconds, nil
}
