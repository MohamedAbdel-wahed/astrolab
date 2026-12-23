package astrolab

import (
	"encoding/json"
	"math"
	"reflect"
)

// The engine's own retention, in days, for a setting that Storage leaves out.
const (
	defaultRetentionRaw     = 14
	defaultRetentionParquet = 400
)

const (
	keyRetentionRaw     = "retention_days_raw"
	keyRetentionParquet = "retention_days_parquet"
)

// retention is what the application's settings say prune keeps. It is written to astrolab.toml
// and sent with every prune, so an engine reading other settings refuses instead of deleting.
func (s *Settings) retention() (map[string]int64, error) {
	days := map[string]int64{keyRetentionRaw: defaultRetentionRaw, keyRetentionParquet: defaultRetentionParquet}
	for _, key := range []string{keyRetentionRaw, keyRetentionParquet} {
		value, set := s.Storage[key]
		if !set {
			continue
		}
		n, ok := whole(value)
		if !ok {
			return nil, invalid("storage."+key, "must be a whole number of days")
		}
		days[key] = n
	}
	return days, nil
}

// whole reads a non-negative integer of any integer type.
func whole(value any) (int64, bool) {
	if n, ok := value.(json.Number); ok {
		i, ok := integer(n)
		return i, ok && i >= 0
	}
	switch v := reflect.ValueOf(value); {
	case v.CanInt():
		return v.Int(), v.Int() >= 0
	case v.CanUint():
		return int64(v.Uint()), v.Uint() <= math.MaxInt64
	}
	return 0, false
}
