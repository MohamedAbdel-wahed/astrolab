//! Deterministic, streaming input generator for the benchmarks (`docs/verification.md`, checks 3,
//! 9 and 10).
//!
//! ```text
//! generate events --count N --days D --seed S --end <RFC3339> --out FILE
//! generate nginx  --bytes N --seed S --end <RFC3339> --out FILE
//! ```
//!
//! `events` writes NDJSON byte for byte as `ingest` writes its raw files (writer id `gen`, one
//! file, time ordered) over the `D` days before `--end`. `nginx` writes whole lines of combined
//! plus `$request_time` format until at least `N` bytes, spread over the seven days before
//! `--end`; one line in every block of 100000 is malformed. The same arguments always give the
//! same bytes, and memory use does not grow with the output.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use astrolab::timestamp::Timestamp;
use std::{
    fmt::{self, Write as _},
    fs::File,
    io::{self, BufWriter, Write},
};

const DAY_MICROS: i64 = 86_400_000_000;
const NGINX_SPAN_SECONDS: u64 = 7 * 86_400;
const MALFORMED_EVERY: u64 = 100_000;
const MAX_DAYS: u64 = 36_500;
const SESSIONS: u64 = 1024;
const USERS: u64 = 200_000;
const PRODUCTS: u64 = 2_000;

/// Why a run failed. Carries no path or input text.
#[derive(Debug)]
pub enum Failure {
    /// The command line was not one of the two documented forms.
    Usage,
    /// The output could not be written.
    Io(io::ErrorKind),
}
impl Failure {
    /// The stable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Io(_) => "io_error",
        }
    }
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage => f.write_str(
                "usage: generate events --count N --days D --seed S --end RFC3339 --out FILE | \
                 generate nginx --bytes N --seed S --end RFC3339 --out FILE",
            ),
            Self::Io(kind) => write!(f, "io_error: {kind}"),
        }
    }
}
impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

/// What was written.
#[derive(Debug, Clone, Copy, Default)]
pub struct Done {
    /// Lines written, malformed ones included.
    pub lines: u64,
    /// Deliberately malformed lines.
    pub malformed: u64,
    /// Bytes written.
    pub bytes: u64,
}
impl Done {
    fn put<W: Write>(&mut self, out: &mut W, line: &str) -> io::Result<()> {
        out.write_all(line.as_bytes())?;
        self.lines += 1;
        self.bytes += line.len() as u64;
        Ok(())
    }
}

/// SplitMix64: small, fast and identical everywhere.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.0)
    }
    /// Uniform enough in `0..n`.
    fn below(&mut self, n: u64) -> u64 {
        ((u128::from(self.next()) * u128::from(n)) >> 64) as u64
    }
    fn percent(&mut self, p: u64) -> bool {
        self.below(100) < p
    }
}
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
/// The item whose cumulative weight covers a random draw.
fn weighted<'a, T>(rng: &mut Rng, items: &'a [(u64, T)]) -> &'a T {
    let mut draw = rng.below(items.iter().map(|(w, _)| w).sum());
    for (weight, item) in items {
        if draw < *weight {
            return item;
        }
        draw -= weight;
    }
    &items[items.len() - 1].1
}

const CITIES: [(u64, &str); 8] = [
    (40, "Cairo"),
    (20, "Giza"),
    (15, "Alexandria"),
    (7, "Mansoura"),
    (6, "Tanta"),
    (5, "Asyut"),
    (4, "Port Said"),
    (3, "Aswan"),
];

#[derive(Clone, Copy)]
enum Stage {
    Browsing(u64),
    Carting,
    Paying,
    Gone,
}
#[derive(Clone, Copy)]
struct Session {
    user: u64,
    product: u64,
    stage: Stage,
}
impl Session {
    fn new(rng: &mut Rng) -> Self {
        Self {
            user: rng.below(USERS),
            product: 0,
            stage: Stage::Browsing(1 + rng.below(5)),
        }
    }
}

fn invalid_time() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

/// Writes `count` events over the `days` days ending at `end_micros` (exclusive).
pub fn events<W: Write>(
    out: &mut W,
    count: u64,
    days: u64,
    seed: u64,
    end_micros: i64,
) -> io::Result<Done> {
    let span = i64::try_from(days)
        .ok()
        .and_then(|d| d.checked_mul(DAY_MICROS))
        .ok_or_else(invalid_time)?;
    let start = end_micros.checked_sub(span).ok_or_else(invalid_time)?;
    let at = |i: u64| {
        start + (u128::from(span.unsigned_abs()) * u128::from(i) / u128::from(count)) as i64
    };
    let mut rng = Rng(seed);
    // A fixed pool of concurrent visitors: their funnels interleave, and memory stays flat.
    let mut pool: Vec<Session> = (0..(count / 16).clamp(1, SESSIONS))
        .map(|_| Session::new(&mut rng))
        .collect();
    let mut done = Done::default();
    let mut line = String::with_capacity(256);
    for i in 0..count {
        let slot = rng.below(pool.len() as u64) as usize;
        let mut session = pool[slot];
        let (name, next) = match session.stage {
            Stage::Browsing(left) => {
                // Squaring skews views towards low product numbers.
                let r = rng.below(PRODUCTS);
                session.product = r * r / PRODUCTS;
                let next = match left {
                    2.. => Stage::Browsing(left - 1),
                    _ if rng.percent(35) => Stage::Carting,
                    _ => Stage::Gone,
                };
                ("product_viewed", next)
            }
            Stage::Carting => {
                let next = if rng.percent(40) {
                    Stage::Paying
                } else {
                    Stage::Gone
                };
                ("added_to_cart", next)
            }
            Stage::Paying | Stage::Gone => ("order_paid", Stage::Gone),
        };
        let (lo, hi) = (at(i), at(i + 1));
        let micros = lo + rng.below((hi - lo).max(1) as u64) as i64;
        let ts =
            Timestamp::from_micros(micros.div_euclid(1_000) * 1_000).map_err(|_| invalid_time())?;
        // The city belongs to the user, not to the event.
        let city = *weighted(&mut Rng(session.user), &CITIES);
        let user = session.user;
        let seq = i + 1;
        line.clear();
        // Keys in sorted order, as ingest serialises them.
        let written = if name == "order_paid" {
            // Integer piasters: a per-product price, a quantity and flat shipping.
            let price = 2_500 + mix(session.product) % 250_000;
            let amount = price * (1 + rng.below(3)) + 4_500;
            writeln!(
                line,
                r#"{{"amount":{amount},"city":"{city}","event":"{name}","ingest_seq":{seq},"ts":"{ts}","user_id":"u{user}","writer_id":"gen"}}"#
            )
        } else {
            let product = session.product;
            writeln!(
                line,
                r#"{{"city":"{city}","event":"{name}","ingest_seq":{seq},"product_id":"p{product}","ts":"{ts}","user_id":"u{user}","writer_id":"gen"}}"#
            )
        };
        written.map_err(io::Error::other)?;
        done.put(out, &line)?;
        session.stage = next;
        pool[slot] = match next {
            Stage::Gone => Session::new(&mut rng),
            _ => session,
        };
    }
    Ok(done)
}

#[derive(Clone, Copy)]
struct Route {
    method: &'static str,
    /// The path, cut where the numbers go.
    parts: &'static [&'static str],
    base_ms: u64,
}
const fn route(method: &'static str, parts: &'static [&'static str], base_ms: u64) -> Route {
    Route {
        method,
        parts,
        base_ms,
    }
}
const ROUTES: [(u64, Route); 9] = [
    (350, route("GET", &["/api/products"], 25)),
    (300, route("GET", &["/users/", ""], 10)),
    (150, route("GET", &["/api/products?page=", ""], 30)),
    (100, route("GET", &["/"], 4)),
    (60, route("GET", &["/api/search?q=item", ""], 180)),
    (20, route("GET", &["/orders/", "/items/", ""], 400)),
    (14, route("POST", &["/api/cart"], 80)),
    (5, route("POST", &["/api/checkout"], 600)),
    (1, route("GET", &["/admin/reports"], 1500)),
];
const STATUSES: [(u64, u64); 5] = [(930, 200), (40, 304), (18, 404), (9, 302), (3, 500)];
const AGENTS: [(u64, &str); 4] = [
    (50, "Mozilla/5.0 (Linux; Android 14) Chrome/130.0 Mobile"),
    (25, "Mozilla/5.0 (Windows NT 10.0; Win64) Chrome/130.0"),
    (20, "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0) Safari/604.1"),
    (5, "curl/8.5.0"),
];

fn access_line(line: &mut String, rng: &mut Rng, time: &str) -> fmt::Result {
    let ip = rng.next();
    write!(
        line,
        "41.{}.{}.{} - - [{time}] \"",
        ip & 255,
        (ip >> 8) & 255,
        (ip >> 16) & 255
    )?;
    let route = weighted(rng, &ROUTES);
    write!(line, "{} ", route.method)?;
    for (i, part) in route.parts.iter().enumerate() {
        if i > 0 {
            write!(line, "{}", 1 + rng.below(50_000))?;
        }
        line.push_str(part);
    }
    let status = weighted(rng, &STATUSES);
    let size = 120 + rng.below(20_000);
    let agent = weighted(rng, &AGENTS);
    // Around the route's base, with a long tail: each doubling has a 1 in 8 chance.
    let mut ms = route.base_ms / 2 + rng.below(route.base_ms + 1);
    for _ in 0..5 {
        if rng.below(8) != 0 {
            break;
        }
        ms *= 2;
    }
    writeln!(
        line,
        " HTTP/1.1\" {status} {size} \"-\" \"{agent}\" {}.{:03}",
        ms / 1000,
        ms % 1000
    )
}

/// Writes at least `bytes` bytes of access log ending before `end_micros`, with one malformed line
/// in every block of `malformed_every` lines.
pub fn nginx<W: Write>(
    out: &mut W,
    bytes: u64,
    seed: u64,
    end_micros: i64,
    malformed_every: u64,
) -> io::Result<Done> {
    let start = end_micros.div_euclid(1_000_000) - NGINX_SPAN_SECONDS as i64;
    let mut rng = Rng(seed);
    let mut done = Done::default();
    let mut line = String::with_capacity(512);
    let (mut second, mut time) = (None, String::new());
    let mut bad_at = 0;
    while done.bytes < bytes {
        // Position in the file is position in time.
        let now = start
            + (u128::from(done.bytes) * u128::from(NGINX_SPAN_SECONDS) / u128::from(bytes)) as i64;
        if second != Some(now) {
            second = Some(now);
            time = chrono::DateTime::from_timestamp(now, 0)
                .ok_or_else(invalid_time)?
                .format("%d/%b/%Y:%H:%M:%S +0000")
                .to_string();
        }
        if done.lines % malformed_every == 0 {
            bad_at = done.lines + rng.below(malformed_every);
        }
        line.clear();
        access_line(&mut line, &mut rng, &time).map_err(io::Error::other)?;
        if done.lines == bad_at {
            done.malformed += 1;
            match rng.below(3) {
                // Cut off inside the request.
                0 => {
                    let cut = line.find('"').map_or(0, |i| i + 6);
                    line.truncate(cut);
                    line.push('\n');
                }
                // What nginx logs for a 400, and for TLS sent to a plain port.
                kind => {
                    line.clear();
                    let request = if kind == 1 { "-" } else { r"\x16\x03\x01" };
                    writeln!(
                        line,
                        "41.0.0.1 - - [{time}] \"{request}\" 400 157 \"-\" \"-\" 0.000"
                    )
                    .map_err(io::Error::other)?;
                }
            }
        }
        done.put(out, &line)?;
    }
    Ok(done)
}

/// Runs one command line (without the program name) and returns the report for stdout.
pub fn run(args: &[String]) -> Result<String, Failure> {
    let (kind, rest) = args.split_first().ok_or(Failure::Usage)?;
    let names: &[&str] = match kind.as_str() {
        "events" => &["--count", "--days", "--seed", "--end", "--out"],
        "nginx" => &["--bytes", "--seed", "--end", "--out"],
        _ => return Err(Failure::Usage),
    };
    if rest.len() != names.len() * 2 {
        return Err(Failure::Usage);
    }
    // With the length fixed, finding every name proves there are no extras or repeats.
    let (pairs, _) = rest.as_chunks::<2>();
    let value = |name: &str| {
        pairs
            .iter()
            .find(|[flag, _]| flag == name)
            .map(|[_, value]| value.as_str())
            .ok_or(Failure::Usage)
    };
    for name in names {
        value(name)?;
    }
    let number = |name| value(name)?.parse::<u64>().map_err(|_| Failure::Usage);
    let seed = number("--seed")?;
    let end = Timestamp::parse(value("--end")?)
        .map_err(|_| Failure::Usage)?
        .micros();
    let path = value("--out")?;
    let create = || File::create(path).map(|f| BufWriter::with_capacity(1 << 16, f));
    if kind == "events" {
        let (count, days) = (number("--count")?, number("--days")?);
        if !(1..=MAX_DAYS).contains(&days) {
            return Err(Failure::Usage);
        }
        let mut out = create()?;
        let done = events(&mut out, count, days, seed, end)?;
        out.flush()?;
        Ok(format!("events={} bytes={}", done.lines, done.bytes))
    } else {
        let bytes = number("--bytes")?;
        let mut out = create()?;
        let done = nginx(&mut out, bytes, seed, end, MALFORMED_EVERY)?;
        out.flush()?;
        Ok(format!(
            "lines={} malformed={} bytes={}",
            done.lines, done.malformed, done.bytes
        ))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(report) => println!("{report}"),
        Err(failure) => {
            eprintln!("{failure}");
            std::process::exit(if failure.code() == "usage" { 2 } else { 1 });
        }
    }
}
