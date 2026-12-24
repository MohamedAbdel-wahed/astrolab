//! Fuzz target: reading entries must never panic on arbitrary log bytes. The first byte picks
//! the source and the second the record limit; the rest is the file, also asked for by the ids
//! it gives.
#![no_main]
use astrolab::{config::Config, entries::run, limits::CancellationToken};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let [which, cap, data @ ..] = input else {
        return;
    };
    let source = ["laravel", "nginx", "jsonl", "nginx_error"][usize::from(*which) % 4];
    let dir = std::env::temp_dir().join(format!("astrolab-fuzz-entries-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temporary directory");
    std::fs::write(dir.join("x.log"), data).expect("temporary file");
    let parser = match source {
        "nginx" => "nginx_combined_request_time",
        other => other,
    };
    let mut config = Config::from_toml(&format!(
        "[sources.x]\nkind = \"logs\"\nparser = \"{parser}\"\nbase_dir = \"{}\"\nglob = \"x.log\"\n",
        dir.display()
    ))
    .expect("configuration");
    config.limits.max_record_bytes = u64::from(*cap) * 16;
    let ask = |request: String| run(request.as_bytes(), &config, &CancellationToken::default());
    for mode in ["list", "groups"] {
        let request = format!("{{\"source\":\"x\",\"mode\":\"{mode}\",\"limit\":2}}");
        let Ok(answer) = ask(request) else { continue };
        for entry in &answer.entries {
            let id = entry["id"].as_str().unwrap_or("x");
            let _ = ask(format!(
                "{{\"source\":\"x\",\"mode\":\"entry\",\"id\":\"{id}\"}}"
            ));
        }
        if let Some(next) = answer.next {
            let _ = ask(format!("{{\"source\":\"x\",\"cursor\":\"{next}\"}}"));
        }
    }
});
