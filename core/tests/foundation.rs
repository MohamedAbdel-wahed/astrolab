use astrolab::{
    config::{Config, Segment},
    error::{Error, IoKind, LimitName, SpecIssue},
    limits::{Limits, clamp},
    result::{Column, ColumnType, Value, checked_add},
    spec::{Ident, SpecLimits},
};
use serde_json::json;

fn ident(s: &str) -> Ident {
    serde_json::from_value(json!(s)).unwrap()
}

#[test]
fn money_is_exact_and_schema_guided() {
    let value = Value::Money {
        minor: 9_007_199_254_740_993,
        currency: "EGP".into(),
        scale: 2,
    };
    let wire = serde_json::to_value(&value).unwrap();
    assert_eq!(wire, json!("9007199254740993"));
    let column = Column {
        name: ident("amount_sum"),
        column_type: ColumnType::Money {
            currency: "EGP".into(),
            scale: 2,
        },
    };
    assert_eq!(column.decode(wire).unwrap(), value);
    let json = serde_json::to_string(&value).unwrap();
    let mut deserializer = serde_json::Deserializer::from_str(&json);
    let decoded = serde::de::DeserializeSeed::deserialize(&column, &mut deserializer).unwrap();
    assert_eq!(decoded, value);
    assert!(column.decode(json!(12550)).is_err());
    assert_eq!(
        checked_add(9_007_199_254_740_992, 1, ident("amount")).unwrap(),
        9_007_199_254_740_993
    );
    assert_eq!(
        checked_add(i64::MAX, 1, ident("amount"))
            .unwrap_err()
            .code(),
        "arithmetic_overflow"
    );
    assert_eq!(
        checked_add(i64::MIN, -1, ident("amount"))
            .unwrap_err()
            .code(),
        "arithmetic_overflow"
    );
}

#[test]
fn errors_never_expose_secrets_or_paths() {
    let variants = vec![
        Error::SpecInvalid {
            issue: SpecIssue::Shape,
        },
        Error::LimitExceeded {
            limit: LimitName::MaxGroupCardinality,
            value: 100_000,
        },
        Error::Timeout,
        Error::TooBusy,
        Error::SourceUnknown {
            source: ident("events"),
        },
        Error::FieldNotAllowed {
            field: ident("amount"),
        },
        Error::SecurityNotConfigured,
        Error::MoneyMustBeMinorUnits {
            field: ident("amount"),
        },
        Error::ArithmeticOverflow {
            field: ident("amount"),
        },
        Error::ResultTooLarge { value: 8_388_608 },
        Error::ProtocolVersionUnsupported,
        Error::EngineUnavailable,
        Error::IoError {
            source: ident("nginx"),
            kind: IoKind::PermissionDenied,
        },
        // A discovered file name cannot be carried by a caller-facing refusal.
        Error::PathRefused {
            source: ident("nginx"),
            reason: astrolab::error::PathRefusal::OutsideBase,
        },
    ];
    for err in variants {
        for rendered in [err.to_string(), serde_json::to_string(&err).unwrap()] {
            for secret in [
                "/etc/passwd",
                "/var/log/private",
                "SUPER_SECRET_PASSWORD",
                "postgres://secret@host/db",
                "RAW_ROW_SENTINEL",
            ] {
                assert!(!rendered.contains(secret), "{rendered}");
            }
            assert!(!rendered.contains('/'), "{rendered}");
        }
        let envelope = serde_json::to_value(&err).unwrap();
        assert_eq!(envelope["code"], err.code());
        assert!(envelope["message"].is_string());
        assert!(envelope["details"].is_object());
    }
    assert!(serde_json::from_value::<Ident>(json!("/etc/passwd")).is_err());
}

#[test]
fn limits_only_decrease_and_preserve_config_only_fields() {
    let configured = Limits::default();
    assert_eq!(clamp(None, &configured), configured);
    let requested: SpecLimits = serde_json::from_value(json!({"timeout_ms":1,"max_memory_mb":16,"max_rows_scanned":1,"max_result_rows":1,"max_group_cardinality":1,"max_distinct_states":1,"max_partitions_scanned":1})).unwrap();
    let low = clamp(Some(requested), &configured);
    assert_eq!(
        (
            low.timeout_ms,
            low.max_memory_mb,
            low.max_rows_scanned,
            low.max_result_rows,
            low.max_group_cardinality
        ),
        (1, 16, 1, 1, 1)
    );
    let high: SpecLimits = serde_json::from_value(json!({"timeout_ms":3600000,"max_memory_mb":65536,"max_rows_scanned":100000000000_u64,"max_result_rows":10000000,"max_group_cardinality":50000000,"max_distinct_states":1000000000,"max_partitions_scanned":100000})).unwrap();
    assert_eq!(clamp(Some(high), &configured), configured);
    assert_eq!(low.max_distinct_states, 1);
    assert_eq!(low.max_partitions_scanned, 1);
    assert_eq!(low.max_record_bytes, 1_048_576);
    assert_eq!(low.max_concurrent_queries, 4);
    assert_eq!(low.max_spec_bytes, 262_144);
    assert_eq!(low.max_response_bytes, 8_388_608);
}

#[test]
fn configuration_defaults_and_templates() {
    let config = Config::from_toml("").unwrap();
    assert_eq!(config, Config::default());
    assert_eq!(config.limits, Limits::default());
    assert_eq!(config.storage.dir_mode, "0750");
    assert_eq!(config.storage.file_mode, "0640");
    assert_eq!(config.ingest.max_properties, 64);
    assert_eq!(config.ingest.max_value_bytes, 1024);
    assert_eq!(config.ingest.max_event_bytes, 8192);
    assert!(!config.dashboard.enabled);
    assert!(config.security.source.is_none());
    let config = Config::from_toml(
        r#"
[sources.custom]
kind = "logs"
parser = "jsonl"
base_dir = "storage/logs"
glob = "*.jsonl"
queryable = ["amount"]
[sources.custom.money.amount]
currency = "JPY"
scale = 0
[[sources.custom.endpoint_rules]]
match = "/users/:id"
[security]
source = "custom"
"#,
    )
    .unwrap();
    let rule = &config.sources[&ident("custom")].endpoint_rules()[0];
    assert_eq!(
        rule.segments(),
        &[
            Segment::Literal("users".into()),
            Segment::Parameter("id".into())
        ]
    );
    assert!(Config::from_toml("unknown = 1").is_err());
    assert!(Config::from_toml("[sources.x]\nkind='logs'\nparser='jsonl'\nbase_dir='.'\nglob='*'\n[[sources.x.endpoint_rules]]\nmatch='^/users/.*$'").is_err());
}

#[test]
fn documented_config_shape_loads_completely() {
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../docs/configuration.md"
    ))
    .unwrap();
    let toml = doc
        .split_once("```toml\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    let config = Config::from_toml(toml).unwrap();
    assert_eq!(config.limits, Limits::default());
    assert!(matches!(
        config.sources[&ident("reporting")],
        astrolab::config::SourceConfig::Database { .. }
    ));
    let mut documented = serde_json::to_value(config).unwrap();
    let mut defaults = serde_json::to_value(Config::default()).unwrap();
    // The document explicitly marks database sources optional, security.source unset by
    // default, and digest/signature as deployment-specific placeholders.
    documented["sources"]
        .as_object_mut()
        .unwrap()
        .remove("reporting");
    for value in [&mut documented, &mut defaults] {
        value["security"]["source"] = json!(null);
        value["engine"]["sha256"] = json!(null);
        value["engine"]["signature"] = json!(null);
    }
    assert_eq!(documented, defaults);
}

#[test]
fn result_envelope_round_trip_uses_columns_for_string_types() {
    use astrolab::result::QueryResult;
    let wire = json!({
        "rows":[{"amount_sum":"9007199254740993","label":"9007199254740993","bucket":"2026-11-04T00:00:00Z"}],
        "meta":{
            "spec_version":"1.0","columns":[
                {"name":"amount_sum","type":"money","currency":"EGP","scale":2},
                {"name":"label","type":"string"},
                {"name":"bucket","type":"timestamp"}
            ],
            "engine_version":"0.1.0","rows_scanned":1,"skipped_lines":0,"duration_ms":1,
            "cache_hit":false,"partitions_scanned":1,"rollup_used":null,"truncated":false,
            "effective_limits":serde_json::to_value(Limits::default()).unwrap(),
            "effective_window":{"from":"2026-11-04T00:00:00Z","to":"2026-11-05T00:00:00Z"},
            "tzdata_version":"2026b","skipped_null_identity":0,"warnings":[]
        }
    });
    let decoded: QueryResult = serde_json::from_value(wire.clone()).unwrap();
    assert!(matches!(
        decoded.rows[0][&ident("amount_sum")],
        Value::Money {
            minor: 9_007_199_254_740_993,
            ..
        }
    ));
    assert!(matches!(decoded.rows[0][&ident("label")], Value::Str(_)));
    assert!(matches!(
        decoded.rows[0][&ident("bucket")],
        Value::Timestamp(_)
    ));
    assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
    for column in [
        json!({"name":"n","type":"string","currency":"EGP"}),
        json!({"name":"n","type":"money","scale":2}),
        json!({"name":"n","type":"unknown"}),
        json!({"name":"n","type":"money","currency":"EGP","scale":2,"extra":true}),
    ] {
        assert!(
            serde_json::from_value::<Column>(column.clone()).is_err(),
            "accepted {column}"
        );
    }
}

#[test]
fn external_parse_errors_discard_input_excerpts() {
    let input = br#"{"/etc/passwd":"SUPER_SECRET_PASSWORD","raw":"RAW_ROW_SENTINEL"}"#;
    let err = astrolab::spec::from_slice(input).unwrap_err();
    let encoded = serde_json::to_string(&err).unwrap();
    for secret in ["/etc/passwd", "SUPER_SECRET_PASSWORD", "RAW_ROW_SENTINEL"] {
        assert!(!err.to_string().contains(secret));
        assert!(!encoded.contains(secret));
    }
    let err =
        Config::from_toml("password='SUPER_SECRET_PASSWORD'\npath='/etc/passwd'").unwrap_err();
    assert_eq!(err.code(), "spec_invalid");
    assert!(!err.to_string().contains("SUPER_SECRET_PASSWORD"));
}

#[test]
fn a_value_that_is_not_finite_is_an_error_and_never_a_null() {
    for v in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        assert!(serde_json::to_value(Value::F64(v)).is_err(), "{v}");
        assert!(serde_json::to_string(&Value::F64(v)).is_err(), "{v}");
    }
}

#[test]
fn a_scalar_holds_512_characters_and_not_one_more() {
    // Two bytes each: the bound is on characters.
    let text = |n| serde_json::from_value::<astrolab::spec::Scalar>(json!("é".repeat(n)));
    assert!(text(512).is_ok());
    assert!(text(513).is_err());
}
