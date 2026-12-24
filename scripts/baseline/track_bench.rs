//! Copied into adapters/laravel-rust/tests by scripts/baseline/track.sh and removed again:
//! `Astrolab::track` in an application.

use std::{sync::Arc, time::Instant};

use astrolab_laravel::{Astrolab, AstrolabConfig, AstrolabServiceProvider, Props, props};
use laravel::testing::prelude::*;

fn create() -> Application {
    let root = std::env::var("TRACK_STORE").unwrap_or_else(|_| "unused".into());
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(AstrolabServiceProvider::default());
        })
        .with_config(move |config, _| {
            config.section_mut::<AstrolabConfig>().core.storage.root = root.clone();
        })
        .create()
}

fn bench_props(i: usize) -> Props {
    props! {
        amount: 45075 + i % 997,
        city: "Cairo",
        user_id: format!("u{}", i % 200_000),
        product_id: format!("p{}", i % 2000),
        coupon: "SPRING",
        path: "/checkout/confirm",
    }
}

fn report(scenario: &str, mut ns: Vec<u128>) {
    ns.sort_unstable();
    let at = |q: f64| ns[((q * ns.len() as f64).ceil() as usize).max(1) - 1] as f64 / 1000.0;
    println!(
        "RESULT|rust|{scenario}|{}|{:.2}|{:.2}|{:.2}|{:.1}",
        ns.len(),
        at(0.5),
        at(0.99),
        at(0.999),
        ns[ns.len() - 1] as f64 / 1000.0
    );
}

#[laravel::test(app = create)]
async fn zz_bench_track(_app: Application) {
    let Ok(mode) = std::env::var("TRACK_MODE") else {
        return;
    };
    const CALLS: usize = 100_000;
    const BATCH: usize = 2000;
    let service = laravel::resolve::<Astrolab>().await.unwrap();
    match mode.as_str() {
        "latency" => {
            let mut ns = Vec::with_capacity(CALLS);
            let mut flushes = Vec::new();
            for i in 0..CALLS {
                let p = bench_props(i);
                let start = Instant::now();
                Astrolab::track("order_paid", p).await;
                ns.push(start.elapsed().as_nanos());
                if i % BATCH == BATCH - 1 {
                    let start = Instant::now();
                    service.flush().await;
                    flushes.push(start.elapsed().as_nanos());
                }
            }
            report("single caller", ns);
            report("flush() of 2000 events (not part of track)", flushes);

            // The application context does not follow a spawned thread, so these threads call what
            // track() calls once it has resolved the service.
            const CALLERS: usize = 8;
            let shared = Arc::new(service);
            let mut ns = Vec::with_capacity(CALLS);
            for round in 0..CALLS / BATCH {
                let threads: Vec<_> = (0..CALLERS)
                    .map(|c| {
                        let service = Arc::clone(&shared);
                        std::thread::spawn(move || {
                            (0..BATCH / CALLERS)
                                .map(|j| {
                                    let p = bench_props(round * BATCH + c * (BATCH / CALLERS) + j);
                                    let start = Instant::now();
                                    service.record("order_paid", p);
                                    start.elapsed().as_nanos()
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                for thread in threads {
                    ns.extend(thread.join().unwrap());
                }
                shared.flush().await;
            }
            report("8 concurrent callers (threads, record())", ns);
        }
        "trace" => {
            Astrolab::track("order_paid", bench_props(0)).await;
            let _ = std::fs::metadata("/nonexistent/ASTRO_BEGIN");
            for i in 0..3000 {
                Astrolab::track("order_paid", bench_props(i)).await;
            }
            if std::env::var("TRACK_SABOTAGE").is_ok_and(|v| !v.is_empty()) {
                let _ = std::fs::write(std::env::temp_dir().join("sabotage"), "x");
            }
            let _ = std::fs::metadata("/nonexistent/ASTRO_END");
        }
        _ => panic!("unknown TRACK_MODE"),
    }
}
