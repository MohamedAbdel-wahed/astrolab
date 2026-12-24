//! The `entries` operation over the CLI and the daemon.
use astrolab_engine::testkit::*;
use serde_json::{Value, json};
use std::fs;

fn sandbox(tail: &str) -> Sandbox {
    let sb = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    sb.write_config("", tail);
    fs::create_dir_all(sb.path("logs")).unwrap();
    let hit = |second: u8, status: u16| {
        format!(
            "192.0.2.1 - - [01/Mar/2026:00:00:{second:02} +0000] \"GET /a?token=made-up-value HTTP/1.1\" {status} 1 \"-\" \"agent\" 0.1\n"
        )
    };
    fs::write(
        sb.path("logs/access.log"),
        format!("{}{}", hit(1, 200), hit(2, 500)),
    )
    .unwrap();
    sb
}

fn ask(sb: &Sandbox, request: &Value) -> Out {
    sb.cli(&["entries"], request.to_string().as_bytes())
}

#[test]
fn the_cli_and_the_daemon_give_the_same_answer() {
    let sb = sandbox("");
    let out = ask(&sb, &json!({"source":"nginx","limit":1}));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stderr.is_empty());
    let answer = out.stdout_json();
    assert_eq!(answer["parser"], "nginx");
    assert_eq!(answer["entries"][0]["status"], 500);
    assert_eq!(answer["complete"], true);
    assert!(answer["next"].is_string());
    let d = sb.spawn_daemon(&[]);
    let reply = call(&d.socket, "entries", &json!({"source":"nginx","limit":1}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"], answer);
    // Asking again gives the same, and the cursor goes on.
    let next = call(
        &d.socket,
        "entries",
        &json!({"source":"nginx","limit":1,"cursor":answer["next"]}),
    );
    assert_eq!(next["result"]["entries"][0]["status"], 200);
    assert_eq!(next["result"]["next"], Value::Null);
    let id = next["result"]["entries"][0]["id"].clone();
    let one = ask(&sb, &json!({"source":"nginx","mode":"entry","id":id})).stdout_json();
    assert_eq!(one["entries"][0]["target"], "/a?token=[hidden]");
}

#[test]
fn refusals_are_the_envelope_and_name_no_path() {
    let sb = sandbox("");
    let d = sb.spawn_daemon(&[]);
    for (request, code) in [
        (json!({"source":"nginx","nope":1}), "spec_invalid"),
        (json!({"source":"nginx","levels":["info"]}), "spec_invalid"),
        (json!({"source":"events"}), "source_unknown"),
        (json!({"source":"made_up"}), "source_unknown"),
    ] {
        let out = ask(&sb, &request);
        assert_eq!(
            (out.code, out.error_code().as_str()),
            (1, code),
            "{request}"
        );
        assert!(out.stdout.is_empty());
        let reply = call(&d.socket, "entries", &request);
        assert_eq!(reply["error"]["code"], code, "{request}");
        let dir = sb.path("logs").display().to_string();
        assert!(!out.all_text().contains(&dir) && !reply.to_string().contains(&dir));
    }
    fs::remove_dir_all(sb.path("logs")).unwrap();
    let out = ask(&sb, &json!({"source":"nginx"}));
    assert_eq!(out.error_code(), "io_error");
    assert!(!out.stderr.contains(&sb.path("logs").display().to_string()));
}

#[test]
fn the_payload_and_the_reply_are_capped() {
    let sb = sandbox("[limits]\nmax_response_bytes = 200\nmax_spec_bytes = 100\n");
    let out = ask(&sb, &json!({"source":"nginx"}));
    assert_eq!(out.error_code(), "result_too_large");
    let out = ask(&sb, &json!({"source":"nginx","search":"x".repeat(150)}));
    assert_eq!(out.error_code(), "limit_exceeded");
    let d = sb.spawn_daemon(&[]);
    let reply = call(&d.socket, "entries", &json!({"source":"nginx"}));
    assert_eq!(reply["error"]["code"], "result_too_large");
}

#[test]
fn it_takes_no_argument_and_unknown_ops_still_list_it() {
    let sb = sandbox("");
    let out = sb.cli(&["entries", "nginx"], b"");
    assert_eq!((out.code, out.error_code().as_str()), (2, "usage_error"));
    let d = sb.spawn_daemon(&[]);
    let reply = call(&d.socket, "entriez", &json!({}));
    assert_eq!(reply["error"]["code"], "unknown_op");
    assert!(
        reply["error"]["details"]["ops"]
            .as_array()
            .unwrap()
            .contains(&json!("entries"))
    );
}
