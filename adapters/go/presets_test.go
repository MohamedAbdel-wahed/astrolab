package astrolab_test

import (
	"errors"
	"reflect"
	"testing"

	astrolab "github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go"
)

const dayBefore = "2026-12-03T00:00:00Z"

func TestSlowestEndpoints(t *testing.T) {
	// Earlier measures, grouping and ordering are replaced, as in PHP.
	expectSameSpec(t, astrolab.OnLogs("nginx").
		Count("stale").GroupBy("status").OrderBy("stale", "asc").
		SlowestEndpoints(10).
		Between(dayBefore, to),
		"nginx-slowest-endpoints")

	spec, err := astrolab.OnLogs("nginx").SlowestEndpoints(3, "route").LastHours(1).Spec()
	if err != nil {
		t.Fatalf("Spec: %v", err)
	}
	query := spec["query"].(map[string]any)
	// Never aliased, as in PHP: the column is named after the field.
	want := []map[string]any{{"field": "route"}}
	if !reflect.DeepEqual(query["group_by"], want) || query["limit"] != 3 {
		t.Errorf("group_by/limit = %v/%v", query["group_by"], query["limit"])
	}
}

func TestErrorRateIsTwoMeasuresOfOneQuery(t *testing.T) {
	expectSameSpec(t, astrolab.OnLogs("nginx").
		Named("nginx-error-rate").
		Count("stale").OrderBy("stale", "asc").GroupBy("status").
		ErrorRate().ByEndpoint().
		Bucket("none").Timezone("UTC").
		Between(dayBefore, to),
		"nginx-error-rate")
}

func TestPresetsDoNotChangeTheBaseQuery(t *testing.T) {
	base := astrolab.OnLogs("nginx").Count("n").GroupBy("status").LastHours(1)
	before, err := base.JSON()
	if err != nil {
		t.Fatalf("JSON: %v", err)
	}
	base.SlowestEndpoints(5)
	base.ErrorRate()
	base.ByEndpoint()
	after, err := base.JSON()
	if err != nil {
		t.Fatalf("JSON: %v", err)
	}
	if string(before) != string(after) {
		t.Errorf("base changed:\n%s\n%s", before, after)
	}
}

func TestPresetRefusals(t *testing.T) {
	cases := map[string]astrolab.Query{
		"slowest on events":       astrolab.New().SlowestEndpoints(10),
		"error rate on events":    astrolab.New().ErrorRate(),
		"by endpoint on events":   astrolab.New().ByEndpoint(),
		"slowest on threshold":    astrolab.OnLogs("nginx").Threshold(1, "gte").SlowestEndpoints(10),
		"error rate on threshold": astrolab.OnLogs("nginx").Threshold(1, "gte").ErrorRate(),
		"zero rows":               astrolab.OnLogs("nginx").SlowestEndpoints(0),
		"two fields":              astrolab.OnLogs("nginx").SlowestEndpoints(1, "a", "b"),
		"two endpoint fields":     astrolab.OnLogs("nginx").ByEndpoint("a", "b"),
		"bad field":               astrolab.OnLogs("nginx").SlowestEndpoints(1, "a b"),
	}
	for name, query := range cases {
		if !isSpecError(query.LastHours(1).Err()) {
			t.Errorf("%s: err = %#v, want *SpecError", name, query.Err())
		}
	}
}

func securityConfig() astrolab.SecurityConfig {
	return astrolab.SecurityConfig{
		Source:     "auth",
		SourceKind: "logs",
		FailedLogins: astrolab.FailedLoginsConfig{
			OutcomeField: "outcome", FailedValue: "failed", ActorField: "remote_addr",
		},
	}
}

func securityClient(t *testing.T, config astrolab.SecurityConfig) *astrolab.Client {
	t.Helper()
	return clientFor(t, astrolab.Config{Transport: &recordingTransport{}, Security: config})
}

func TestFailedLogins(t *testing.T) {
	logins := securityClient(t, securityConfig()).Security().FailedLogins().
		Threshold(20, "gte").PerMinutes(10).Between(dayBefore, to)

	// The preset is sliding and leaves ordering to the caller; a sliding result orders by peak.
	expectSameSpec(t, logins.OrderBy("peak", "desc"), "security-failed-logins")

	spec, err := logins.Spec()
	if err != nil {
		t.Fatalf("Spec: %v", err)
	}
	if mode := spec["query"].(map[string]any)["window_mode"]; mode != "sliding" {
		t.Errorf("window_mode = %v, want sliding by default", mode)
	}
}

func TestFailedLoginsSourceNames(t *testing.T) {
	cases := []struct {
		source, kind string
		want         map[string]any
	}{
		{"events", "events", map[string]any{"kind": "events"}},
		{"audit", "events", map[string]any{"kind": "events", "name": "audit"}},
		{"events", "logs", map[string]any{"kind": "logs", "name": "events"}},
	}
	for _, c := range cases {
		config := securityConfig()
		config.Source, config.SourceKind = c.source, c.kind
		spec, err := securityClient(t, config).Security().FailedLogins().Threshold(1, "gte").PerMinutes(1).LastHours(1).Spec()
		if err != nil {
			t.Fatalf("Spec: %v", err)
		}
		if !reflect.DeepEqual(spec["source"], c.want) {
			t.Errorf("%s/%s: source = %v, want %v", c.source, c.kind, spec["source"], c.want)
		}
	}
}

func TestUnconfiguredSecurityNamesTheKey(t *testing.T) {
	cases := []struct {
		key    string
		damage func(*astrolab.SecurityConfig)
	}{
		{"security.source", func(c *astrolab.SecurityConfig) { c.Source = "" }},
		{"security.source_kind", func(c *astrolab.SecurityConfig) { c.SourceKind = "database" }},
		{"security.failed_logins.outcome_field", func(c *astrolab.SecurityConfig) { c.FailedLogins.OutcomeField = "" }},
		{"security.failed_logins.failed_value", func(c *astrolab.SecurityConfig) { c.FailedLogins.FailedValue = nil }},
		{"security.failed_logins.failed_value", func(c *astrolab.SecurityConfig) { c.FailedLogins.FailedValue = "" }},
		{"security.failed_logins.actor_field", func(c *astrolab.SecurityConfig) { c.FailedLogins.ActorField = "" }},
	}
	for _, c := range cases {
		config := securityConfig()
		c.damage(&config)
		err := securityClient(t, config).Security().FailedLogins().Threshold(1, "gte").PerMinutes(1).LastHours(1).Err()
		var configErr *astrolab.ConfigError
		if !errors.As(err, &configErr) {
			t.Fatalf("%s: err = %#v, want *ConfigError", c.key, err)
		}
		if configErr.Code != astrolab.CodeSecurityNotConfigured || configErr.Key != c.key {
			t.Errorf("code/key = %q/%q, want %s/%s", configErr.Code, configErr.Key, astrolab.CodeSecurityNotConfigured, c.key)
		}
	}
}
