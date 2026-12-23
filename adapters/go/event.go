package astrolab

import (
	"math"
	"reflect"
	"regexp"
	"strconv"
	"time"
)

// Props are an event's properties. The identity keys user_id, session_id and anon_id (a string or
// an integer) and ts (a time.Time or an RFC 3339 string) are lifted out into the event itself.
type Props map[string]any

const (
	// wireTime keeps the value's own offset and floors to microseconds.
	wireTime = "2006-01-02T15:04:05.999999Z07:00"
	// wireNow is the default ts: UTC with exactly six fraction digits.
	wireNow = "2006-01-02T15:04:05.000000Z07:00"
)

var timestampShape = regexp.MustCompile(`^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,9})?(Z|[+-]\d{2}:\d{2})$`)

// encodeEvent turns one Track call into the JSON of the core's IncomingEvent. Encoding here, not
// at flush, is what makes a later change to the caller's maps and slices harmless.
//
// It deliberately does not redact, truncate, allowlist or size-limit anything: those are the
// core's job (Principle I).
func encodeEvent(name string, props Props, moneyFields []string) ([]byte, error) {
	if err := checkName(name, "event"); err != nil {
		return nil, err
	}

	event := map[string]any{"event": name}
	properties := make(map[string]any, len(props))
	for key, value := range props {
		switch key {
		case "event", "ingest_seq", "writer_id":
			return nil, specErrorf("%q is a reserved column and cannot be a property (it would shadow the real field).", key)
		case "ts":
			ts, err := timestamp(value)
			if err != nil {
				return nil, err
			}
			event["ts"] = ts
		case "user_id", "session_id", "anon_id":
			id, err := identity(key, value)
			if err != nil {
				return nil, err
			}
			event[key] = id
		default:
			switch at := value.(type) {
			case time.Time:
				value = at.Format(wireTime)
			case *time.Time:
				if at != nil {
					value = at.Format(wireTime)
				}
			}
			properties[key] = value
		}
	}
	if _, ok := event["ts"]; !ok {
		event["ts"] = time.Now().UTC().Format(wireNow)
	}

	for _, field := range moneyFields {
		value, ok := properties[field]
		if !ok || value == nil {
			continue
		}
		units, ok := minorUnits(value)
		if !ok {
			return nil, &SpecError{Code: CodeMoneyMustBeMinorUnits, Message: strconv.Quote(field) +
				" is a declared money field and must be an integer count of minor units (450.75 is 45075). " +
				"Floats and numeric strings are never rounded or coerced."}
		}
		// A plain int64, so a named type's MarshalJSON cannot rewrite the amount.
		properties[field] = units
	}
	event["properties"] = properties

	body, err := encodeJSON(event)
	if err != nil {
		// The encoder's message can quote the value, so it is not passed on.
		return nil, specErrorf("event %s has a property that cannot be encoded as JSON.", show(name))
	}
	return body, nil
}

func minorUnits(value any) (int64, bool) {
	v := reflect.ValueOf(value)
	switch {
	case v.CanInt():
		return v.Int(), true
	case v.CanUint() && v.Uint() <= math.MaxInt64:
		return int64(v.Uint()), true
	}
	return 0, false
}

// identity renders an identity value as the string column the core expects; nil stays nil.
func identity(key string, value any) (any, error) {
	if value == nil {
		return nil, nil
	}
	v := reflect.ValueOf(value)
	switch {
	case v.Kind() == reflect.String:
		return v.String(), nil
	case v.CanInt():
		return strconv.FormatInt(v.Int(), 10), nil
	case v.CanUint():
		return strconv.FormatUint(v.Uint(), 10), nil
	}
	return nil, specErrorf("%q must be a string or integer.", key)
}

func timestamp(value any) (string, error) {
	switch at := value.(type) {
	case time.Time:
		return at.Format(wireTime), nil
	case *time.Time:
		if at != nil {
			return at.Format(wireTime), nil
		}
	case string:
		if len(at) <= 40 && timestampShape.MatchString(at) {
			if _, err := time.Parse(time.RFC3339, at); err == nil {
				return at, nil
			}
		}
	}
	return "", specErrorf(`"ts" must be a time.Time or an RFC 3339 string with an explicit offset, e.g. 2026-12-04T00:00:00Z.`)
}
