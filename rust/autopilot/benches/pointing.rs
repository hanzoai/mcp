//! Pointing at one control on a public screenshot, over the reference's case
//! list, which is read from its checkout when this runs. The screenshots come
//! from the datasets' own pages at pinned revisions into a folder outside this
//! repository; only the manifest of what was fetched is kept here. They are
//! test items: nothing is tuned on them.
//!
//!   cargo bench --bench pointing -- --cases <file> --shots <dir> [--fetch yes]
//!   cargo bench --bench pointing -- --cases <file> --shots <dir> [--set uipad] [--limit 5]
//!
//! The model is asked through the pilot's own brain, with a window that
//! describes no controls, so the picture is all there is. The pictures are sent
//! as they are (the reference shrinks them to 1440 pixels wide first).

mod support;
#[path = "support/vision.rs"]
mod vision;

use hanzo_autopilot::brain::{Brain, Config, Screen, Thought};
use hanzo_autopilot::{Act, Rect, Window};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map};
use sha2::Digest;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Deserialize)]
struct List {
    images: Vec<Image>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Image {
    url: String,
    sha256: String,
    zip: Option<Part>,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
struct Part {
    offset: u64,
    bytes: u64,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    set: String,
    request: String,
    /// left, top, right, bottom as shares of the picture.
    r#box: [f64; 4],
    image: String,
}

#[derive(Serialize)]
struct Entry {
    sha256: String,
    set: String,
    source: String,
    revision: String,
    licence: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    zip: Option<Part>,
    bytes: usize,
}

fn licence(set: &str) -> &'static str {
    match set {
        "uipad" | "screenspot-pro" => "MIT (dataset card)",
        "screenspot-v2" => "Apache-2.0 (dataset card)",
        "osworld-g" => "Apache-2.0 (README badge only; no licence file found)",
        _ => "unknown",
    }
}

fn hex(data: &[u8]) -> String {
    sha2::Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn fetch(list: &List, shots: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(shots)?;
    // No account, no token, a generic name.
    let client = reqwest::blocking::Client::builder()
        .user_agent("bench")
        .timeout(std::time::Duration::from_secs(120))
        .build()?;
    let mut manifest = Vec::new();
    let mut failed = Vec::new();
    for image in &list.images {
        let set = list
            .cases
            .iter()
            .find(|c| c.image == image.sha256)
            .map_or("unused", |c| c.set.as_str());
        let revision = image
            .url
            .split("/resolve/")
            .nth(1)
            .or_else(|| image.url.split("/raw/").nth(1))
            .or_else(|| image.url.split("raw.githubusercontent.com/").nth(1).and_then(|r| r.splitn(3, '/').nth(2)))
            .and_then(|r| r.split('/').next())
            .unwrap_or_default();
        anyhow::ensure!(revision.len() == 40, "not pinned to a revision: {}", image.url);
        let file = shots.join(format!("{}.png", image.sha256));
        let data = match std::fs::read(&file) {
            Ok(data) => data,
            Err(_) => {
                let mut request = client.get(&image.url);
                if let Some(part) = image.zip {
                    let last = part.offset + part.bytes - 1;
                    request = request.header("Range", format!("bytes={}-{last}", part.offset));
                }
                let got = request.send().and_then(|r| r.error_for_status()).and_then(|r| {
                    let status = r.status().as_u16();
                    Ok((status, r.bytes()?))
                });
                let (status, body) = match got {
                    Ok(got) => got,
                    Err(e) => {
                        failed.push(format!("{}: {e}", image.url));
                        continue;
                    }
                };
                let data = match image.zip {
                    Some(_) => {
                        anyhow::ensure!(status == 206, "the whole zip was sent: {}", image.url);
                        let mut data = Vec::new();
                        flate2::read::DeflateDecoder::new(&body[..]).read_to_end(&mut data)?;
                        data
                    }
                    None => body.to_vec(),
                };
                if hex(&data) != image.sha256 {
                    failed.push(format!("{}: not the expected file", image.url));
                    continue;
                }
                std::fs::write(&file, &data)?;
                data
            }
        };
        anyhow::ensure!(hex(&data) == image.sha256, "{} has changed", file.display());
        manifest.push(Entry {
            sha256: image.sha256.clone(),
            set: set.into(),
            source: image.url.clone(),
            revision: revision.into(),
            licence: licence(set),
            zip: image.zip,
            bytes: data.len(),
        });
    }
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("benches/pointing.json");
    std::fs::write(&path, serde_json::to_string_pretty(&manifest)? + "\n")?;
    println!("{} of {} screenshots; manifest in {}", manifest.len(), list.images.len(), path.display());
    anyhow::ensure!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let (Some(cases), Some(shots)) = (support::arg("cases"), support::arg("shots")) else {
        println!("pointing needs --cases <file> and --shots <dir>; nothing measured");
        return Ok(());
    };
    let list: List = serde_json::from_str(&std::fs::read_to_string(&cases)?)?;
    let shots = PathBuf::from(shots);
    if support::arg("fetch").is_some() {
        return fetch(&list, &shots);
    }
    let mut report = support::Report::start("pointing");
    let stubbed = support::arg("stub").is_some();
    let local = match stubbed {
        true => vision::stub(10, 10)?,
        false => support::arg("model").unwrap_or_else(|| support::HANZOD.into()),
    };
    report.asks(&local);
    let brain = Brain::new(Config {
        local,
        ..Config::default()
    })?;
    if let Err(e) = brain.model() {
        println!("waiting for the model: {e}");
        report.write(json!({"status": "waiting for the model", "why": e.to_string()}))?;
        return Ok(());
    }
    let only = support::arg("set");
    let limit = support::number("limit", usize::MAX);
    let mut taken: BTreeMap<&str, usize> = BTreeMap::new();
    let (mut rows, mut tallies) = (Vec::new(), BTreeMap::<String, (usize, Vec<f64>)>::new());
    for case in &list.cases {
        if only.as_deref().is_some_and(|s| s != case.set) {
            continue;
        }
        let count = taken.entry(case.set.as_str()).or_default();
        if *count >= limit {
            continue;
        }
        *count += 1;
        let picture = vision::png(&shots.join(format!("{}.png", case.image)))?;
        let (w, h) = (picture.w as i32, picture.h as i32);
        let window = Window {
            id: 1,
            pid: 100,
            app: "screen".into(),
            title: String::new(),
            rect: Rect { x: 0, y: 0, w, h },
            focused: true,
        };
        let screen = Screen {
            window: Some(window.clone()),
            windows: vec![window],
            elements: Vec::new(),
            terminals: Vec::new(),
        };
        // "click:" is seen as a request to look and is no rule's own verb.
        let part = format!("click: {}", case.request);
        let mut shot = || Ok(picture.clone());
        let start = Instant::now();
        let thought = brain.plan(&part, &screen, &mut shot);
        let ms = start.elapsed().as_secs_f64() * 1e3;
        let (hit, said) = match &thought {
            Ok(Thought::Act(plan)) => match plan.acts.first() {
                Some(Act::Click { x, y, .. }) => {
                    let (fx, fy) = (f64::from(*x) / f64::from(w), f64::from(*y) / f64::from(h));
                    let [l, t, r, b] = case.r#box;
                    (fx >= l && fx <= r && fy >= t && fy <= b, format!("{x},{y}"))
                }
                other => (false, format!("{other:?}")),
            },
            Ok(Thought::Say(text)) | Ok(Thought::Ask(text)) => (false, text.clone()),
            Err(e) => (false, format!("error: {e}")),
        };
        // OSWorld-G's licence is the weakest, so it is never added to the rest.
        let line = if case.set == "osworld-g" { "line:osworld-g alone" } else { "line:without osworld-g" };
        for key in [case.set.clone(), line.into()] {
            let tally = tallies.entry(key).or_default();
            tally.0 += usize::from(hit);
            tally.1.push(ms);
        }
        println!("{} {:<22} {ms:>8.0} ms  {said:.80}", if hit { "hit " } else { "miss" }, case.id);
        rows.push(json!({"id": case.id, "set": case.set, "hit": hit, "ms": ms, "said": said, "picture": [w, h]}));
    }
    let mut results = Map::new();
    for (name, (hits, times)) in tallies {
        let (score, time) = (support::share(hits, times.len()), support::timing(&times));
        support::show(&format!("{name} hit"), &score);
        support::show(&format!("{name} time"), &time);
        results.insert(name, json!({"hit": score, "time": time}));
    }
    results.insert("stub".into(), json!(stubbed));
    results.insert("cases".into(), rows.into());
    report.write(results.into())?;
    Ok(())
}
