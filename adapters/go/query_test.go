package astrolab_test

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"testing"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

const (
	from = "2026-11-04T00:00:00Z"
	to   = "2026-12-04T00:00:00Z"
)

// example reads a reference spec from spec/v1/examples/. These files are the contract: the three
// adapters are only interchangeable (verification check 5) if each reproduces them exactly.
func example(t *testing.T, name string) map[string]any {
	t.Helper()
	path := filepath.Join("..", "..", "spec", "v1", "examples", name+".json")
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	var spec map[string]any
	if err := json.Unmarshal(raw, &spec); err != nil {
		t.Fatalf("parse %s: %v", path, err)
	}
	return spec
}

// normalise compares through JSON, so an int written as int and one written as int64 are equal
// and key order is irrelevant — but a 400 that became 400.0, or a dropped key, is not.
func normalise(t *testing.T, v any) any {
	t.Helper()
	raw, err := json.Marshal(v)
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	var out any
	if err := json.Unmarshal(raw, &out); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	return out
}

func expectSameSpec(t *testing.T, q astrolab.Query, name string) {
	t.Helper()
	built, err := q.Spec()
	if err != nil {
		t.Fatalf("%s: %v", name, err)
	}
	got, want := normalise(t, built), normalise(t, example(t, name))
	if !reflect.DeepEqual(got, want) {
		gotJSON, _ := json.MarshalIndent(got, "", "  ")
		wantJSON, _ := json.MarshalIndent(want, "", "  ")
		t.Errorf("%s does not match the reference spec\n--- built ---\n%s\n--- expected ---\n%s", name, gotJSON, wantJSON)
	}
}

func TestReproducesReferenceSpecs(t *testing.T) {
	t.Run("adhoc-distinct-monthly", func(t *testing.T) {
		expectSameSpec(t, astrolab.New().
			WhereEq("city", "Cairo").
			CountDistinct("user_id", "").
			Between("2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z").
			Monthly(),
			"adhoc-distinct-monthly")
	})

	t.Run("daily-revenue", func(t *testing.T) {
		expectSameSpec(t, astrolab.New().
			Named("daily-revenue").
			Events("order_paid").
			Sum("amount", "").
			GroupBy("city").
			Between(from, to).
			Daily(),
			"daily-revenue")
	})

	t.Run("export-revenue-csv", func(t *testing.T) {
		expectSameSpec(t, astrolab.New().
			Named("daily-revenue").
			Events("order_paid").
			Sum("amount", "").
			GroupBy("city").
			Between(from, to).
			Daily().
			Cached(600).
			ExportAs("revenue.csv"),
			"export-revenue-csv")
	})

	t.Run("funnel-checkout", func(t *testing.T) {
		expectSameSpec(t, astrolab.Funnel("product_viewed", "added_to_cart", "order_paid").
			Identity("user_id").
			Within("1 day").
			Between(from, to),
			"funnel-checkout")
	})

	t.Run("retention-signup", func(t *testing.T) {
		expectSameSpec(t, astrolab.Retention("user_signed_up").
			Identity("user_id").
			Weekly().
			Days(1, 7, 30).
			Between("2026-06-01T00:00:00Z", to),
			"retention-signup")
	})

	t.Run("nginx-slowest-endpoints", func(t *testing.T) {
		expectSameSpec(t, astrolab.OnLogs("nginx").
			Quantile("request_time", 0.95, "p95_request_time").
			Count("requests").
			GroupBy("endpoint").
			OrderBy("p95_request_time", "desc").
			Limit(10).
			Between("2026-12-03T00:00:00Z", to),
			"nginx-slowest-endpoints")
	})

	t.Run("nginx-error-rate", func(t *testing.T) {
		errors := astrolab.Cmp("status", "gte", 400)
		expectSameSpec(t, astrolab.OnLogs("nginx").
			Named("nginx-error-rate").
			Count("requests").
			Select(astrolab.Measure{As: "errors", Fn: "count", Where: &errors}).
			GroupBy("endpoint").
			OrderBy("errors", "desc").
			Between("2026-12-03T00:00:00Z", to).
			Bucket("none"),
			"nginx-error-rate")
	})

	t.Run("security-failed-logins", func(t *testing.T) {
		expectSameSpec(t, astrolab.OnLogs("auth").
			WhereEq("outcome", "failed").
			Count("failed_logins").
			GroupBy("remote_addr").
			PerMinutes(10).
			Sliding().
			Threshold(20, "gte").
			OrderBy("peak", "desc").
			Between("2026-12-03T00:00:00Z", to),
			"security-failed-logins")
	})
}

func TestJSONIsNotHTMLEscaped(t *testing.T) {
	// A caller's string must arrive as the bytes the schema was checked against: Go's default
	// encoder would turn `a<b` into `a<b`, which is valid JSON but no longer the same text.
	q := astrolab.New().WhereEq("referrer", "a<b&c>d").Count("hits").LastDays(1)
	raw, err := q.JSON()
	if err != nil {
		t.Fatalf("JSON: %v", err)
	}
	if want := `"a<b&c>d"`; !contains(string(raw), want) {
		t.Errorf("JSON() escaped the value; wanted %s in %s", want, raw)
	}
}

func contains(haystack, needle string) bool {
	return len(haystack) >= len(needle) && (func() bool {
		for i := 0; i+len(needle) <= len(haystack); i++ {
			if haystack[i:i+len(needle)] == needle {
				return true
			}
		}
		return false
	})()
}

func TestRelativeWindowCarriesTheUnitUntouched(t *testing.T) {
	// Decision A3: only the core resolves a relative window. An adapter that subtracted 30 days
	// here would be a second clock, and two adapters would disagree at a DST boundary.
	spec, err := astrolab.New().Count("hits").LastDays(30).Spec()
	if err != nil {
		t.Fatalf("Spec: %v", err)
	}
	window := spec["time"].(map[string]any)
	last, ok := window["last"].(map[string]any)
	if !ok {
		t.Fatalf("time.last missing: %v", window)
	}
	if last["days"] != 30 {
		t.Errorf("time.last.days = %v, want 30", last["days"])
	}
	if _, resolved := window["from"]; resolved {
		t.Error("the adapter resolved the window itself; only the core may do that")
	}
}

func TestRefusals(t *testing.T) {
	cases := []struct {
		name string
		spec func() (map[string]any, error)
	}{
		{"a field name with a space", func() (map[string]any, error) {
			return astrolab.New().GroupBy("city name").Count("n").LastDays(1).Spec()
		}},
		{"a quoted injection in a field name", func() (map[string]any, error) {
			return astrolab.New().GroupBy(`city"; DROP TABLE x --`).Count("n").LastDays(1).Spec()
		}},
		{"an unknown filter operator", func() (map[string]any, error) {
			return astrolab.New().WhereCmp("city", "LIKE", "Cai%").Count("n").LastDays(1).Spec()
		}},
		{"a mixed-type set", func() (map[string]any, error) {
			return astrolab.New().Where(astrolab.In("status", 400, "500")).Count("n").LastDays(1).Spec()
		}},
		{"an integer past 2^53", func() (map[string]any, error) {
			return astrolab.New().WhereEq("amount", int64(9007199254740993)).Count("n").LastDays(1).Spec()
		}},
		{"a reversed between", func() (map[string]any, error) {
			return astrolab.New().Where(astrolab.Between("status", 500, 400)).Count("n").LastDays(1).Spec()
		}},
		{"four nested combinators", func() (map[string]any, error) {
			deep := astrolab.All(astrolab.Any(astrolab.Not(astrolab.All(astrolab.Eq("a", 1)))))
			return astrolab.New().Where(deep).Count("n").LastDays(1).Spec()
		}},
		{"no time window", func() (map[string]any, error) {
			return astrolab.New().Count("n").Spec()
		}},
		{"no measure", func() (map[string]any, error) {
			return astrolab.New().LastDays(1).Spec()
		}},
		{"a duplicate output name", func() (map[string]any, error) {
			return astrolab.New().Count("n").Sum("amount", "n").LastDays(1).Spec()
		}},
		{"a reserved output name on a bucketed aggregate", func() (map[string]any, error) {
			return astrolab.New().Count("bucket").LastDays(1).Daily().Spec()
		}},
		{"an export filename that is a path", func() (map[string]any, error) {
			return astrolab.New().Count("n").LastDays(1).ExportAs("../../etc/passwd").Spec()
		}},
		{"a free-form duration", func() (map[string]any, error) {
			return astrolab.Funnel("a", "b").Identity("u").Within("next tuesday").Between(from, to).Spec()
		}},
		{"a funnel without identity", func() (map[string]any, error) {
			return astrolab.Funnel("a", "b").Within("1 day").Between(from, to).Spec()
		}},
		{"a sliding threshold on a quantile", func() (map[string]any, error) {
			return astrolab.OnLogs("auth").Quantile("request_time", 0.5, "p50").
				PerMinutes(10).Sliding().Threshold(1, "gte").Between(from, to).Spec()
		}},
		{"a raised limit", func() (map[string]any, error) {
			return astrolab.New().Count("n").LastDays(1).
				WithLimits(map[string]int64{"max_rows_scanned": 100000000001}).Spec()
		}},
		{"events on a log source", func() (map[string]any, error) {
			return astrolab.OnLogs("nginx").Events("order_paid").Count("n").LastDays(1).Spec()
		}},
		{"a bucket on a funnel", func() (map[string]any, error) {
			return astrolab.Funnel("a", "b").Identity("u").Within("1 day").Daily().Between(from, to).Spec()
		}},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			spec, err := tc.spec()
			if err == nil {
				built, _ := json.Marshal(spec)
				t.Fatalf("accepted %s: %s", tc.name, built)
			}
			var specErr *astrolab.SpecError
			if !asSpecError(err, &specErr) {
				t.Fatalf("error is %T, want *astrolab.SpecError", err)
			}
			if specErr.Code != astrolab.CodeSpecInvalid {
				t.Errorf("code = %q, want %q", specErr.Code, astrolab.CodeSpecInvalid)
			}
		})
	}
}

func asSpecError(err error, target **astrolab.SpecError) bool {
	if e, ok := err.(*astrolab.SpecError); ok {
		*target = e
		return true
	}
	return false
}

func TestQueryValueIsReusable(t *testing.T) {
	// Every method returns a copy, so a base query can be shared without one branch's group_by
	// leaking into another's.
	base := astrolab.New().Events("order_paid").Sum("amount", "revenue").LastDays(7)
	byCity, err := base.GroupBy("city").Spec()
	if err != nil {
		t.Fatalf("byCity: %v", err)
	}
	plain, err := base.Spec()
	if err != nil {
		t.Fatalf("plain: %v", err)
	}
	if _, grouped := plain["query"].(map[string]any)["group_by"]; grouped {
		t.Error("GroupBy mutated the base query")
	}
	if _, grouped := byCity["query"].(map[string]any)["group_by"]; !grouped {
		t.Error("GroupBy did not apply to the derived query")
	}
}

func TestThresholdAcceptsTheSymbolsOfThePHPAdapter(t *testing.T) {
	for symbol, want := range map[string]string{">=": "gte", ">": "gt", "<=": "lte", "<": "lt", "gte": "gte", "lt": "lt"} {
		spec, err := astrolab.New().Count("n").Threshold(1, symbol).PerMinutes(1).LastDays(1).Spec()
		if err != nil {
			t.Errorf("%s: %v", symbol, err)
			continue
		}
		if got := spec["query"].(map[string]any)["op"]; got != want {
			t.Errorf("%s: op %v, want %s", symbol, got, want)
		}
	}
	for _, refused := range []string{"=", "==", "!=", "eq", ""} {
		if astrolab.New().Count("n").Threshold(1, refused).Err() == nil {
			t.Errorf("%q was accepted", refused)
		}
	}
}
