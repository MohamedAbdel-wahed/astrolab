package astrolab

import (
	"encoding/json"
	"math"
	"strings"
	"unicode/utf8"
)

// Filter limits.
const (
	// MaxCombinatorDepth is the number of all/any/not allowed above a comparison, as the schema
	// bounds it: the unrolled filter_d1..d4 chain, not a recursive $ref (Principle II).
	MaxCombinatorDepth = 3
	// MaxFilterWidth is the most children one combinator may hold.
	MaxFilterWidth = 8
	// MaxFilterString is the cap on a filter string, in characters.
	MaxFilterString = 512
	// MaxSafeInt is 2^53: beyond it a JSON number cannot survive every reader (semantics §14).
	MaxSafeInt = 9007199254740992
)

// A Filter is an immutable boolean tree over comparisons — the spec's `filter`. There is no
// caller-supplied expression: the operator set below is the whole language.
//
// A Filter carries its own construction error rather than panicking, so a chain stays readable;
// the error surfaces from [Query.Spec].
type Filter struct {
	node  map[string]any
	depth int
	err   error
}

var scalarOps = map[string]bool{
	"eq": true, "ne": true, "lt": true, "lte": true, "gt": true, "gte": true,
	"contains": true, "starts_with": true, "ends_with": true,
}

var opSymbols = map[string]string{
	"=": "eq", "==": "eq", "!=": "ne", "<>": "ne",
	"<": "lt", "<=": "lte", ">": "gt", ">=": "gte",
}

// Err reports why a Filter is unusable, or nil.
func (f Filter) Err() error { return f.err }

// Map returns the filter as the spec node it encodes. The returned map is a copy of the top
// level, so a caller cannot mutate the Filter.
func (f Filter) Map() map[string]any {
	out := make(map[string]any, len(f.node))
	for k, v := range f.node {
		out[k] = v
	}
	return out
}

func badFilter(err error) Filter { return Filter{err: err} }

// Eq matches a field against one value. A nil value is refused: `eq null` can never match, so
// [IsNull] is what the caller meant.
func Eq(field string, value any) Filter {
	if value == nil {
		return badFilter(specErrorf("Eq(%s, nil) can never match; use IsNull or IsNotNull.", show(field)))
	}
	return Cmp(field, "eq", value)
}

// Cmp matches a field with one of the closed scalar operators: eq, ne, lt, lte, gt, gte,
// contains, starts_with, ends_with, or the symbols =, ==, !=, <>, <, <=, >, >=.
func Cmp(field, op string, value any) Filter {
	if err := checkName(field, "field"); err != nil {
		return badFilter(err)
	}
	if mapped, ok := opSymbols[op]; ok {
		op = mapped
	}
	if !scalarOps[op] {
		return badFilter(specErrorf("unknown filter operator %s.", show(op)))
	}
	v, err := scalar(value)
	if err != nil {
		return badFilter(err)
	}
	if op == "contains" || op == "starts_with" || op == "ends_with" {
		if _, ok := v.(string); !ok {
			return badFilter(specErrorf("operator %q needs a string operand (semantics §13).", op))
		}
	}
	if op == "lt" || op == "lte" || op == "gt" || op == "gte" {
		switch v.(type) {
		case int64, float64, string:
		default:
			return badFilter(specErrorf("operator %q needs a number or a string operand.", op))
		}
	}
	return Filter{node: map[string]any{"field": field, "op": op, "value": v}}
}

// In matches a field against a set of 1 to 100 values, all of one type. Duplicates have no
// semantic effect (semantics §13) and are dropped.
func In(field string, values ...any) Filter { return set(field, "in", values) }

// NotIn is In, negated.
func NotIn(field string, values ...any) Filter { return set(field, "not_in", values) }

// Between matches an inclusive range. Both bounds must be the same type, and low must not exceed
// high: a reversed range is a mistake, never an empty result.
func Between(field string, low, high any) Filter {
	if err := checkName(field, "field"); err != nil {
		return badFilter(err)
	}
	l, err := scalar(low)
	if err != nil {
		return badFilter(err)
	}
	h, err := scalar(high)
	if err != nil {
		return badFilter(err)
	}
	if err := sameType([]any{l, h}, "Between"); err != nil {
		return badFilter(err)
	}
	reversed := false
	switch lv := l.(type) {
	case int64:
		reversed = lv > h.(int64)
	case float64:
		reversed = lv > h.(float64)
	case string:
		reversed = lv > h.(string)
	default:
		return badFilter(specErrorf("Between needs two numbers or two strings."))
	}
	if reversed {
		return badFilter(specErrorf("Between range is reversed (low > high); the core rejects it as spec_invalid."))
	}
	return Filter{node: map[string]any{"field": field, "op": "between", "low": l, "high": h}}
}

// IsNull matches a missing or null field.
func IsNull(field string) Filter { return unary(field, "is_null") }

// IsNotNull matches a present, non-null field.
func IsNotNull(field string) Filter { return unary(field, "is_not_null") }

func unary(field, op string) Filter {
	if err := checkName(field, "field"); err != nil {
		return badFilter(err)
	}
	return Filter{node: map[string]any{"field": field, "op": op}}
}

// All is a conjunction of 1 to 8 filters.
func All(filters ...Filter) Filter { return combine("all", filters) }

// Any is a disjunction of 1 to 8 filters.
func Any(filters ...Filter) Filter { return combine("any", filters) }

// Not negates one filter.
func Not(filter Filter) Filter { return combine("not", []Filter{filter}) }

func combine(kind string, filters []Filter) Filter {
	if len(filters) == 0 || len(filters) > MaxFilterWidth {
		return badFilter(specErrorf("%s needs between 1 and %d filters.", kind, MaxFilterWidth))
	}
	depth := 0
	children := make([]any, 0, len(filters))
	for _, f := range filters {
		if f.err != nil {
			return f
		}
		if f.depth > depth {
			depth = f.depth
		}
		children = append(children, f.node)
	}
	depth++
	if depth > MaxCombinatorDepth {
		return badFilter(specErrorf(
			"filter nesting is too deep: at most %d nested all/any/not above a comparison.",
			MaxCombinatorDepth,
		))
	}
	if kind == "not" {
		return Filter{node: map[string]any{kind: children[0]}, depth: depth}
	}
	return Filter{node: map[string]any{kind: children}, depth: depth}
}

func set(field, op string, values []any) Filter {
	if err := checkName(field, "field"); err != nil {
		return badFilter(err)
	}
	if len(values) == 0 || len(values) > 100 {
		return badFilter(specErrorf("%s needs between 1 and 100 values.", op))
	}
	checked := make([]any, 0, len(values))
	for _, v := range values {
		c, err := scalar(v)
		if err != nil {
			return badFilter(err)
		}
		checked = append(checked, c)
	}
	if err := sameType(checked, op); err != nil {
		return badFilter(err)
	}
	seen := make(map[string]bool, len(checked))
	unique := make([]any, 0, len(checked))
	for _, v := range checked {
		key, err := json.Marshal(v)
		if err != nil {
			return badFilter(specErrorf("a filter value cannot be encoded as JSON."))
		}
		if seen[string(key)] {
			continue
		}
		seen[string(key)] = true
		unique = append(unique, v)
	}
	return Filter{node: map[string]any{"field": field, "op": op, "values": unique}}
}

// scalar validates one comparison value against the schema's `scalar` and normalises it, so an
// int8 and an int both arrive as int64 and two specs built from different Go types are equal.
func scalar(value any) (any, error) {
	switch v := value.(type) {
	case nil:
		return nil, nil
	case bool:
		return v, nil
	case int:
		return boundedInt(int64(v))
	case int8:
		return boundedInt(int64(v))
	case int16:
		return boundedInt(int64(v))
	case int32:
		return boundedInt(int64(v))
	case int64:
		return boundedInt(v)
	case uint:
		return boundedUint(uint64(v))
	case uint8:
		return boundedUint(uint64(v))
	case uint16:
		return boundedUint(uint64(v))
	case uint32:
		return boundedUint(uint64(v))
	case uint64:
		return boundedUint(v)
	case float32:
		return boundedFloat(float64(v))
	case float64:
		return boundedFloat(v)
	case string:
		if !utf8.ValidString(v) {
			return nil, specErrorf("filter values must be well-formed UTF-8.")
		}
		if utf8.RuneCountInString(v) > MaxFilterString {
			return nil, specErrorf("a filter string is capped at %d characters.", MaxFilterString)
		}
		return v, nil
	default:
		return nil, specErrorf("a filter value must be a string, number, boolean or null.")
	}
}

func boundedInt(v int64) (any, error) {
	if v > MaxSafeInt || v < -MaxSafeInt {
		return nil, specErrorf("integers beyond 2^53 cannot appear in a spec (semantics §14).")
	}
	return v, nil
}

func boundedUint(v uint64) (any, error) {
	if v > MaxSafeInt {
		return nil, specErrorf("integers beyond 2^53 cannot appear in a spec (semantics §14).")
	}
	return int64(v), nil
}

func boundedFloat(v float64) (any, error) {
	if math.IsNaN(v) || math.IsInf(v, 0) {
		return nil, specErrorf("NaN and infinity cannot appear in a spec (semantics §14).")
	}
	return v, nil
}

// sameType refuses a mixed-type set or range. There is no cross-type coercion anywhere in a spec
// (semantics §13): "20" and 20 are different operands, and guessing which was meant is how a
// filter silently stops matching.
func sameType(values []any, op string) error {
	kinds := make([]string, 0, 2)
	seen := map[string]bool{}
	for _, v := range values {
		var kind string
		switch v.(type) {
		case int64, float64:
			kind = "number"
		case string:
			kind = "string"
		case bool:
			kind = "bool"
		default:
			kind = "null"
		}
		if !seen[kind] {
			seen[kind] = true
			kinds = append(kinds, kind)
		}
	}
	if len(kinds) > 1 {
		return specErrorf("%s needs operands of one type; got %s.", op, strings.Join(kinds, " and "))
	}
	return nil
}
