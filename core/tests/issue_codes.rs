use astrolab::error::{Error, SpecIssue};

#[test]
fn every_issue_has_a_unique_stable_code_equal_to_its_serialized_form() {
    let mut seen = std::collections::HashSet::new();
    for issue in SpecIssue::ALL {
        let serialized = serde_json::to_value(issue).unwrap();
        assert_eq!(serialized, issue.as_str(), "{issue:?}");
        assert!(
            seen.insert(issue.as_str()),
            "duplicate code {}",
            issue.as_str()
        );
        assert_eq!(SpecIssue::from_code(issue.as_str()), Some(*issue));
        let envelope = serde_json::to_value(Error::SpecInvalid { issue: *issue }).unwrap();
        assert_eq!(envelope["code"], "spec_invalid");
        assert_eq!(envelope["details"]["reason"], issue.as_str());
    }
    assert_eq!(SpecIssue::from_code("not_a_reason"), None);
    assert_eq!(SpecIssue::from_code(""), None);
}

#[test]
fn json_profile_reasons_are_all_present() {
    for code in [
        "json_syntax",
        "json_invalid_utf8",
        "json_byte_order_mark",
        "json_trailing_content",
        "json_comment",
        "json_trailing_comma",
        "json_duplicate_key",
        "json_integer_float",
        "json_non_finite_number",
        "json_non_json_literal",
        "json_lone_surrogate",
        "json_integer_out_of_i64",
        "json_integer_beyond_2_53",
        "json_number_syntax",
        "json_nesting_exceeded",
        "json_wrong_type",
        "identifier_empty_segment",
        "reserved_column_collision",
        "time_bucket_not_applicable",
        "predicate_operand_type",
        "predicate_range_type_mismatch",
        "predicate_range_reversed",
        "predicate_set_mixed_types",
        "sliding_measure_unsupported",
        "time_window_ambiguous",
        "time_window_incomplete",
    ] {
        assert!(SpecIssue::from_code(code).is_some(), "{code}");
    }
}

#[test]
fn a_hostile_input_cannot_choose_the_reported_reason() {
    // serde reflects unknown field names in its messages; only this crate's own marker at the
    // very start of a message is trusted, so a field named like a reason code stays `shape`.
    for key in [
        "astrolab:json_comment",
        "json_comment",
        "astrolab:identifier_empty_segment",
    ] {
        let doc = format!(
            r#"{{"spec_version":"1.0","{key}":1,"source":{{"kind":"events"}},"time":{{"from":"2026-11-04T00:00:00Z","to":"2026-12-04T00:00:00Z"}},"query":{{"kind":"aggregate","select":[{{"as":"n","fn":"count"}}]}}}}"#
        );
        let error = astrolab::spec::from_slice(doc.as_bytes()).unwrap_err();
        assert_eq!(
            serde_json::to_value(error).unwrap()["details"]["reason"],
            "shape_invalid",
            "{key}"
        );
    }
}
