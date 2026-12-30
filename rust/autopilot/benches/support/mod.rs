//! What every benchmark records: the machine, its load, the model and engine,
//! and each figure with its count, median, p95 and 95% interval.

#![allow(dead_code)]

use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// On every figure until both sides have run on one Mac.
pub const CAVEAT: &str = "not a same-machine comparison";

static SAME_MACHINE: AtomicBool = AtomicBool::new(false);

/// Both sides run here, one after the other, so figures may be compared.
pub fn same_machine() {
    SAME_MACHINE.store(true, Ordering::Relaxed);
}

fn caveat() -> &'static str {
    if SAME_MACHINE.load(Ordering::Relaxed) {
        "both sides on this machine"
    } else {
        CAVEAT
    }
}

/// Where hanzod on this computer answers.
pub const HANZOD: &str = "http://127.0.0.1:3690/v1";
/// An address nothing answers on, for a benchmark that must not reach a model.
pub const NO_MODEL: &str = "http://127.0.0.1:1/v1";

/// Where results are written unless `--out` says otherwise: beside the build.
pub const RESULTS: &str = concat!(env!("CARGO_TARGET_TMPDIR"), "/results");

pub fn out() -> PathBuf {
    arg("out").map_or_else(|| RESULTS.into(), PathBuf::from)
}

/// The value after `--name` on the command line.
pub fn arg(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a.strip_prefix("--") == Some(name) {
            return args.next();
        }
    }
    None
}

pub fn number(name: &str, default: usize) -> usize {
    arg(name).and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn said(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .or_else(|| said("sysctl", &["-n", "vm.loadavg"]))
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub fn machine() -> Value {
    let cpu = said("sysctl", &["-n", "machdep.cpu.brand_string"]).or_else(|| {
        let list = said("lscpu", &[])?;
        let names: Vec<&str> = list
            .lines()
            .filter_map(|l| l.strip_prefix("Model name:"))
            .map(str::trim)
            .collect();
        Some(names.join(" + "))
    });
    json!({
        "host": said("uname", &["-n"]),
        "system": said("uname", &["-srm"]),
        "cpu": cpu,
        "cores": std::thread::available_parallelism().map(|n| n.get()).ok(),
        "gpu": said("nvidia-smi", &["--query-gpu=name,utilization.gpu", "--format=csv,noheader"]),
    })
}

/// The build under test: this repository's commit, and whether it is clean.
pub fn build() -> Value {
    let root = env!("CARGO_MANIFEST_DIR");
    json!({
        "commit": said("git", &["-C", root, "rev-parse", "HEAD"]),
        "modified": said("git", &["-C", root, "status", "--porcelain", "--untracked-files=no"])
            .map(|s| !s.is_empty()),
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
    })
}

/// The loaded model as hanzod identifies it: checkpoint and engine digests.
/// Null when no engine answers. Nothing here loads, starts or stops one.
pub fn identity(base: &str) -> Value {
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(5))
        .build();
    let Ok(client) = client else {
        return Value::Null;
    };
    let read = || -> Option<Value> {
        let all: Value = client
            .get(format!("{base}/learning/identity"))
            .send()
            .ok()?
            .json()
            .ok()?;
        all["model_id"].as_str()?;
        let mut out = json!({});
        for key in [
            "model_id",
            "base_model_sha256",
            "weights_sha256",
            "identity_sha256",
            "engine_version",
            "binary_sha256",
        ] {
            out[key] = all[key].clone();
        }
        Some(out)
    };
    read().unwrap_or(Value::Null)
}

fn at(sorted: &[f64], rank: usize) -> f64 {
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn round(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// Median and p95 by nearest rank; the interval of the median comes from the
/// order statistics, so it assumes no distribution.
pub fn timing(ms: &[f64]) -> Value {
    if ms.is_empty() {
        return json!({"n": 0, "caveat": caveat()});
    }
    let mut s = ms.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len() as f64;
    let half = 1.96 * n.sqrt() / 2.0;
    let rank = |q: f64| (q * n).ceil().max(1.0) as usize;
    json!({
        "n": s.len(),
        "unit": "ms",
        "median": round(at(&s, rank(0.5))),
        "median_95ci": [round(at(&s, (n / 2.0 - half).floor().max(1.0) as usize)),
                        round(at(&s, (n / 2.0 + half).ceil() as usize + 1))],
        "p90": round(at(&s, rank(0.9))),
        "p95": round(at(&s, rank(0.95))),
        "max": round(at(&s, s.len())),
        "caveat": caveat(),
    })
}

/// A count of successes with its Wilson 95% interval.
pub fn share(passed: usize, n: usize) -> Value {
    if n == 0 {
        return json!({"n": 0, "caveat": caveat()});
    }
    let (p, m, z) = (passed as f64 / n as f64, n as f64, 1.96f64);
    let d = 1.0 + z * z / m;
    let centre = (p + z * z / (2.0 * m)) / d;
    let half = z * (p * (1.0 - p) / m + z * z / (4.0 * m * m)).sqrt() / d;
    json!({
        "passed": passed,
        "n": n,
        "share": round(p),
        "share_95ci": [round((centre - half).max(0.0)), round((centre + half).min(1.0))],
        "caveat": caveat(),
    })
}

/// One line for a person, with the caveat on it.
pub fn show(name: &str, figure: &Value) {
    if figure["n"] == 0 {
        println!("{name:<44} no runs");
    } else if figure["median"].is_number() {
        println!(
            "{name:<44} median {:>10} ms  p95 {:>10} ms  95% CI {}  n {}  [{}]",
            figure["median"],
            figure["p95"],
            figure["median_95ci"],
            figure["n"],
            caveat()
        );
    } else {
        println!(
            "{name:<44} {}/{}  95% CI {}  [{}]",
            figure["passed"],
            figure["n"],
            figure["share_95ci"],
            caveat()
        );
    }
}

/// One benchmark's result file.
pub struct Report {
    name: &'static str,
    head: Value,
    /// The model server this benchmark asks, when it asks one.
    server: Option<String>,
}

impl Report {
    pub fn start(name: &'static str) -> Report {
        let head = json!({
            "benchmark": name,
            "caveat": caveat(),
            "unix_time": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).ok(),
            "machine": machine(),
            "load_before": load(),
            "build": build(),
            "args": std::env::args().skip(1).filter(|a| a != "--bench").collect::<Vec<_>>(),
        });
        Report {
            name,
            head,
            server: None,
        }
    }

    /// Records which model answers at `base`. A benchmark that needs no model
    /// never calls this, so it sends the model server nothing.
    pub fn asks(&mut self, base: &str) {
        self.head["model"] = identity(base);
        self.server = Some(base.to_string());
    }

    /// Writes `<out>/<name>-<time>.json`; nothing is sent anywhere.
    pub fn write(mut self, results: Value) -> anyhow::Result<PathBuf> {
        self.head["load_after"] = json!(load());
        if let Some(base) = &self.server {
            self.head["model_after"] = identity(base);
        }
        self.head["results"] = results;
        let dir = out();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}-{}.json", self.name, self.head["unix_time"]));
        std::fs::write(&path, serde_json::to_string_pretty(&self.head)? + "\n")?;
        println!("wrote {}", path.display());
        Ok(path)
    }
}
