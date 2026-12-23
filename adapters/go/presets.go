package astrolab

// SlowestEndpoints ranks a log source's endpoints by their 95th percentile `request_time` and
// keeps the first n. field is the grouped column, by default the config-normalised "endpoint" (raw
// paths explode group cardinality: semantics §8). It replaces any measures, grouping and ordering
// already on the query.
func (q Query) SlowestEndpoints(n int, field ...string) Query {
	c, endpoint, ok := q.endpointPreset("SlowestEndpoints", field, "aggregate")
	if !ok {
		return c
	}
	c.selects, c.groupBy, c.orderBy = nil, nil, nil
	return c.Quantile("request_time", 0.95, "p95_request_time").
		Count("requests").
		GroupBy(endpoint).
		OrderBy("p95_request_time", "desc").
		Limit(n)
}

// ErrorRate asks for `requests` and `errors` (status >= 400) as two measures of ONE query, so the
// engine scans once (semantics §10). The spec has no arithmetic: [Result.WithErrorRate] divides.
// It replaces any measures and ordering; add [Query.ByEndpoint] to group.
func (q Query) ErrorRate() Query {
	c, _, ok := q.endpointPreset("ErrorRate", nil, "aggregate")
	if !ok {
		return c
	}
	c.selects, c.orderBy = nil, nil
	failed := Cmp("status", "gte", 400)
	return c.Count("requests").
		Select(Measure{As: "errors", Fn: "count", Where: &failed}).
		OrderBy("errors", "desc")
}

// ByEndpoint groups a log query by endpoint, replacing any grouping. field is as in
// [Query.SlowestEndpoints].
func (q Query) ByEndpoint(field ...string) Query {
	c, endpoint, ok := q.endpointPreset("ByEndpoint", field, "aggregate", "threshold")
	if !ok {
		return c
	}
	c.groupBy = nil
	return c.GroupBy(endpoint)
}

func (q Query) endpointPreset(method string, field []string, kinds ...string) (Query, string, bool) {
	c, ok := q.requireKind(method, kinds...)
	if !ok {
		return c, "", false
	}
	if c.source["kind"] != "logs" {
		return c.fail(specErrorf("%s needs a log source: start from OnLogs.", method)), "", false
	}
	switch len(field) {
	case 0:
		return c, "endpoint", true
	case 1:
		return c, field[0], true
	}
	return c.fail(specErrorf("%s takes at most one endpoint field.", method)), "", false
}

// SecurityConfig maps the security presets to a source and its fields (semantics §9).
type SecurityConfig struct {
	// Source is the name of the configured source holding the logins.
	Source string
	// SourceKind is that source's kind, "logs" or "events".
	SourceKind string
	// FailedLogins says which records are failed logins.
	FailedLogins FailedLoginsConfig
}

// FailedLoginsConfig is `security.failed_logins`.
type FailedLoginsConfig struct {
	// OutcomeField equals FailedValue on a failed login.
	OutcomeField string
	// FailedValue is a string, number or bool.
	FailedValue any
	// ActorField is what the threshold groups by.
	ActorField string
}

// Security is the set of security presets. It is not a source.
type Security struct {
	config SecurityConfig
}

// Security returns the presets for this client's [Config.Security].
func (c *Client) Security() Security { return Security{config: c.security} }

// FailedLogins counts failed logins by actor as a SLIDING threshold (decision A5): a tumbling
// window is evaded by pacing attempts across its boundary. Finish it with Threshold, PerMinutes
// and a time window.
//
// Unconfigured, the query carries a [*ConfigError] naming the setting: a source is never guessed,
// and a misconfigured report is never an empty "all clear".
func (s Security) FailedLogins() Query {
	config, mapping := s.config, s.config.FailedLogins
	missing := ""
	switch {
	case config.Source == "":
		missing = "security.source"
	case config.SourceKind != "logs" && config.SourceKind != "events":
		missing = "security.source_kind"
	case mapping.OutcomeField == "":
		missing = "security.failed_logins.outcome_field"
	case mapping.FailedValue == nil || mapping.FailedValue == "":
		missing = "security.failed_logins.failed_value"
	case mapping.ActorField == "":
		missing = "security.failed_logins.actor_field"
	}
	if missing != "" {
		return New().fail(&ConfigError{
			Code:    CodeSecurityNotConfigured,
			Key:     missing,
			Message: "Security().FailedLogins() needs " + missing + " to be set.",
		})
	}

	// The default event store has no name in the spec; a named one does.
	name := config.Source
	if config.SourceKind == "events" && name == "events" {
		name = ""
	}
	return OnSource(config.SourceKind, name).
		Where(Eq(mapping.OutcomeField, mapping.FailedValue)).
		Count("failed_logins").
		GroupBy(mapping.ActorField).
		Sliding()
}
