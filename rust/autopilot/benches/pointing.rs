//! Pointing at one control on a public screenshot, over the reference's case
//! list, which is read from its checkout when this runs. The screenshots come
//! from the datasets' own pages at pinned revisions into a folder outside this
//! repository; only the manifest of what was fetched is kept here. They are
//! test items: nothing is tuned on them.
//!
//! One scorer for any model that returns a point. Sets are reported apart.
//!
//!   pointing --cases <file> --shots <dir> --fetch yes
//!   pointing --cases <file> --shots <dir> --list <dir> [--words <results.json>]
//!   pointing --cases <file> --shots <dir> --answers <file> --label <name> [--about <json>]
//!   pointing --cases <file> --shots <dir> [--model <url>] [--words <results.json>]
//!   pointing --cases <file> --shots <dir> --point yes [--model <url>] [--words <results.json>]
//!
//! `--list` writes `<dir>/cases.jsonl`, one line a case: `id`, `set`,
//! `request`, `picture` (a JPEG at most 1440 pixels wide, what the reference
//! gives its model). A runner answers one line a case to `--answers`: `id`,
//! `x` and `y` as shares of the picture from the left and top (left out when
//! the model gave no point), `ms` from the picture handed to the model to the
//! point read, and if it has them `rss_bytes`, `load` and `said`.
//!
//! `--words` takes the words for each case from a results file of the
//! reference, so both sides are asked the same thing. Without `--answers` the
//! model is asked through the pilot's own brain, with a window that describes
//! no controls, so the picture is all there is. With `--point` the loaded
//! pointing model is asked instead, through the call the pilot makes, with the
//! same JPEG `--list` writes; without one loaded nothing is measured.

mod support;
#[path = "support/vision.rs"]
mod vision;

use base64::Engine as _;
use hanzo_autopilot::brain::{Brain, Config, Eyes, Goal, Model, Models, Next, Screen};
use hanzo_autopilot::{Act, Rect, Window};
use hanzo_computer::Shot;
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
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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
            .or_else(|| {
                image
                    .url
                    .split("raw.githubusercontent.com/")
                    .nth(1)
                    .and_then(|r| r.splitn(3, '/').nth(2))
            })
            .and_then(|r| r.split('/').next())
            .unwrap_or_default();
        anyhow::ensure!(
            revision.len() == 40,
            "not pinned to a revision: {}",
            image.url
        );
        let file = shots.join(format!("{}.png", image.sha256));
        let data = match std::fs::read(&file) {
            Ok(data) => data,
            Err(_) => {
                let mut request = client.get(&image.url);
                if let Some(part) = image.zip {
                    let last = part.offset + part.bytes - 1;
                    request = request.header("Range", format!("bytes={}-{last}", part.offset));
                }
                let got = request
                    .send()
                    .and_then(|r| r.error_for_status())
                    .and_then(|r| {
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
    println!(
        "{} of {} screenshots; manifest in {}",
        manifest.len(),
        list.images.len(),
        path.display()
    );
    anyhow::ensure!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

/// The widest picture the reference gives its model.
const WIDEST: u32 = 1440;

struct Picture(Shot);

impl Eyes for Picture {
    fn shot(&mut self) -> anyhow::Result<Shot> {
        Ok(self.0.clone())
    }
}

/// The size a picture has once it is no wider than `WIDEST`.
fn shown(w: u32, h: u32) -> (u32, u32) {
    if w <= WIDEST {
        return (w, h);
    }
    (
        WIDEST,
        (u64::from(h) * u64::from(WIDEST) / u64::from(w)) as u32,
    )
}

/// The control's size in the picture the model gets: the side of a square of
/// the same area.
fn size(b: [f64; 4], w: u32, h: u32) -> &'static str {
    let (w, h) = shown(w, h);
    let side = ((b[2] - b[0]) * f64::from(w) * (b[3] - b[1]) * f64::from(h)).sqrt();
    if side < 20.0 {
        "under 20 px"
    } else if side < 40.0 {
        "20 to 40 px"
    } else if side <= 80.0 {
        "40 to 80 px"
    } else {
        "over 80 px"
    }
}

/// The words each case is asked with.
fn words(list: &List) -> anyhow::Result<BTreeMap<String, String>> {
    let mut words: BTreeMap<String, String> = list
        .cases
        .iter()
        .map(|c| (c.id.clone(), c.request.clone()))
        .collect();
    if let Some(path) = support::arg("words") {
        #[derive(Deserialize)]
        struct Asked {
            id: String,
            target: String,
        }
        #[derive(Deserialize)]
        struct Theirs {
            results: Vec<Asked>,
        }
        let theirs: Theirs = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        let asked: BTreeMap<String, String> = theirs
            .results
            .into_iter()
            .map(|a| (a.id, a.target))
            .collect();
        for (id, request) in &mut words {
            *request = asked
                .get(id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("{id}: no words for it"))?;
        }
    }
    Ok(words)
}

/// The picture as the reference gives it to its model: a JPEG at most `WIDEST`
/// wide, and its size.
fn jpeg(picture: Shot) -> anyhow::Result<(Vec<u8>, u32, u32)> {
    use fast_image_resize::images::Image as Pixels;
    use fast_image_resize::{PixelType, Resizer};
    let (w, h) = shown(picture.w, picture.h);
    let from = Pixels::from_vec_u8(picture.w, picture.h, picture.rgba, PixelType::U8x4)?;
    let mut to = Pixels::new(w, h, PixelType::U8x4);
    Resizer::new().resize(&from, &mut to, None)?;
    let mut data = Vec::new();
    jpeg_encoder::Encoder::new(&mut data, 90).encode(
        to.buffer(),
        u16::try_from(w)?,
        u16::try_from(h)?,
        jpeg_encoder::ColorType::Rgba,
    )?;
    Ok((data, w, h))
}

/// The point the loaded pointing model gives, as shares of the picture. Only
/// the call is timed.
fn point(models: &Models, model: &Model, picture: Shot, request: &str) -> anyhow::Result<Answer> {
    let (data, w, h) = jpeg(picture)?;
    let url = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(data)
    );
    let start = Instant::now();
    let said = models.point(model, &url, request);
    let mut answer = Answer {
        ms: start.elapsed().as_secs_f64() * 1e3,
        ..Answer::default()
    };
    match said {
        Ok(said) => match (said.value["x"].as_f64(), said.value["y"].as_f64()) {
            (Some(x), Some(y)) => {
                answer.x = Some(x / f64::from(w));
                answer.y = Some(y / f64::from(h));
            }
            _ => answer.said = Some(said.value.to_string()),
        },
        Err(e) => answer.said = Some(format!("error: {e}")),
    }
    Ok(answer)
}

/// The pictures and words a model's own runner needs.
fn prepare(list: &List, shots: &Path, out: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(out)?;
    let words = words(list)?;
    let mut lines = String::new();
    for case in &list.cases {
        let path = out.join(format!("{}.jpg", case.image));
        if !path.exists() {
            let picture = vision::png(&shots.join(format!("{}.png", case.image)))?;
            std::fs::write(&path, jpeg(picture)?.0)?;
        }
        let line =
            json!({"id": case.id, "set": case.set, "request": words[&case.id], "picture": path});
        lines.push_str(&format!("{line}\n"));
    }
    std::fs::write(out.join("cases.jsonl"), lines)?;
    println!(
        "{} cases in {}",
        list.cases.len(),
        out.join("cases.jsonl").display()
    );
    Ok(())
}

#[derive(Deserialize, Default)]
struct Answer {
    id: String,
    x: Option<f64>,
    y: Option<f64>,
    ms: f64,
    rss_bytes: Option<u64>,
    load: Option<f64>,
    said: Option<String>,
}

/// The point the pilot's brain gives for one picture, as shares of it.
fn ask(brain: &Brain, picture: Shot, request: &str) -> Answer {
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
        size: (window.rect.w, window.rect.h),
        window: Some(window.clone()),
        windows: vec![window],
        elements: Vec::new(),
        terminals: Vec::new(),
        menus: Default::default(),
    };
    let mut eyes = Picture(picture);
    // "click:" is seen as a request to look and is no rule's own verb.
    let part = format!("click: {request}");
    let start = Instant::now();
    let next = Goal::new(&part).next(brain, &screen, &mut eyes);
    let mut answer = Answer {
        ms: start.elapsed().as_secs_f64() * 1e3,
        ..Answer::default()
    };
    match next {
        Ok(Next::Act(plan)) => match plan.acts.first() {
            Some(Act::Click { x, y, .. }) => {
                answer.x = Some(f64::from(*x) / f64::from(w));
                answer.y = Some(f64::from(*y) / f64::from(h));
            }
            other => answer.said = Some(format!("{other:?}")),
        },
        Ok(Next::Say(text) | Next::Ask(text) | Next::Done(text) | Next::Stuck(text)) => {
            answer.said = Some(text)
        }
        Ok(Next::Look | Next::Await(_) | Next::Wait) => answer.said = Some("looks again".into()),
        Err(e) => answer.said = Some(format!("error: {e}")),
    }
    answer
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
    if let Some(out) = support::arg("list") {
        return prepare(&list, &shots, Path::new(&out));
    }
    let mut report = support::Report::start("pointing");
    let given: Option<BTreeMap<String, Answer>> = match support::arg("answers") {
        Some(path) => Some(
            std::fs::read_to_string(path)?
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str::<Answer>(l).map(|a| (a.id.clone(), a)))
                .collect::<Result<_, _>>()?,
        ),
        None => None,
    };
    let pointer = match support::arg("point") {
        Some(_) if given.is_none() => {
            let local = support::arg("model").unwrap_or_else(|| support::HANZOD.into());
            report.asks(&local);
            let models = Models::new(Config {
                local,
                ..Config::default()
            })?;
            let Some(model) = models.pointer() else {
                let why = "no pointing model loaded";
                println!("not run: {why}");
                report.write(json!({"status": "not run", "why": why}))?;
                return Ok(());
            };
            Some((models, model))
        }
        _ => None,
    };
    let stubbed = support::arg("stub").is_some();
    let brain = match &given {
        Some(_) => None,
        None if pointer.is_some() => None,
        None => {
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
            Some(brain)
        }
    };
    let words = words(&list)?;
    let only = support::arg("set");
    let limit = support::number("limit", usize::MAX);
    let mut taken: BTreeMap<&str, usize> = BTreeMap::new();
    let (mut rows, mut unanswered) = (Vec::new(), 0usize);
    // Per set, and per set and size: hits, cases and times.
    let mut tallies = BTreeMap::<(String, String), (usize, usize, Vec<f64>)>::new();
    let (mut rss, mut loads) = (None::<u64>, Vec::new());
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
        let (w, h) = (picture.w, picture.h);
        let answer = match (&given, &brain) {
            (Some(given), _) => given.get(&case.id),
            _ => None,
        };
        let asked;
        let answer = match (answer, &brain) {
            (Some(answer), _) => Some(answer),
            (None, Some(brain)) => {
                asked = ask(brain, picture, &words[&case.id]);
                Some(&asked)
            }
            (None, None) => match &pointer {
                Some((models, model)) => {
                    asked = point(models, model, picture, &words[&case.id])?;
                    Some(&asked)
                }
                None => None,
            },
        };
        let place = answer.and_then(|a| Some((a.x?, a.y?)));
        let [l, t, r, b] = case.r#box;
        let hit = place.is_some_and(|(x, y)| x >= l && x <= r && y >= t && y <= b);
        // The first answer may wait for the model to warm up, so its time is
        // left out, as the reference leaves its own out.
        let ms = answer.map(|a| a.ms).filter(|_| !rows.is_empty());
        unanswered += usize::from(answer.is_none());
        rss = rss.max(answer.and_then(|a| a.rss_bytes));
        loads.extend(answer.and_then(|a| a.load));
        let band = size(case.r#box, w, h);
        for key in ["all", band] {
            let tally = tallies.entry((case.set.clone(), key.into())).or_default();
            tally.0 += usize::from(hit);
            tally.1 += 1;
            tally.2.extend(ms);
        }
        let said = answer.and_then(|a| a.said.clone());
        println!(
            "{} {:<22} {:>8.0} ms  {place:?}",
            if hit { "hit " } else { "miss" },
            case.id,
            ms.unwrap_or(0.0)
        );
        rows.push(json!({
            "id": case.id, "set": case.set, "size": band, "hit": hit, "ms": answer.map(|a| a.ms),
            "point": place, "said": said,
        }));
    }
    let (mut sets, mut sizes) = (Map::new(), Map::new());
    for ((set, band), (hits, n, times)) in tallies {
        let score = support::share(hits, n);
        if band == "all" {
            let time = support::timing(&times);
            support::show(&format!("{set} hit"), &score);
            support::show(&format!("{set} time"), &time);
            sets.insert(set, json!({"hit": score, "time": time}));
        } else {
            sizes.entry(set).or_insert_with(|| json!({}))[band] = score;
        }
    }
    let about = match support::arg("about") {
        Some(text) => serde_json::from_str(&text)?,
        None => serde_json::Value::Null,
    };
    let mut results = Map::new();
    results.insert("label".into(), json!(support::arg("label")));
    results.insert("about".into(), about);
    results.insert("sets".into(), sets.into());
    results.insert("by_size".into(), sizes.into());
    results.insert("unanswered".into(), json!(unanswered));
    results.insert("rss_bytes_most".into(), json!(rss));
    results.insert("load_while_answering".into(), support::timing(&loads));
    results.insert("stub".into(), json!(stubbed));
    results.insert(
        "pointing_model".into(),
        json!(pointer.as_ref().map(|(_, m)| &m.name)),
    );
    results.insert("cases".into(), rows.into());
    report.write(results.into())?;
    Ok(())
}
