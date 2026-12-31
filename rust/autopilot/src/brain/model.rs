//! The models a request may be read by. hanzod on this computer first; a cloud
//! only when the person turned it on. Every byte that leaves goes through
//! `Models::send`, which is where that is enforced.

use anyhow::{anyhow, bail, Context as _, Result};
use reqwest::blocking::Client;
use reqwest::{redirect::Policy, Url};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// hanzod on this computer.
pub const LOCAL: &str = "http://127.0.0.1:3690/v1";
/// The Hanzo cloud.
pub const CLOUD: &str = "https://api.hanzo.ai/v1";
/// What the setting that turns the cloud on must say.
pub const CLOUD_NOTICE: &str =
    "Text from your screen is sent to the Hanzo cloud, and may reach an outside model provider.";
/// The model preferred over every other.
const PREFERRED: &str = "zen7";
/// Answers kept.
const KEPT: usize = 32;

/// What was answered to one question and who answered; empty while it is being
/// asked, and after it failed.
type Slot = Arc<Mutex<Option<(Value, String)>>>;

/// The bearer token for this computer (`true`) or the cloud (`false`), asked of
/// the app each time. It is never stored or printed here.
pub type Token = Arc<dyn Fn(bool) -> Option<String> + Send + Sync>;

#[derive(Clone)]
pub struct Config {
    pub local: String,
    pub remote: String,
    /// The person turned the cloud on. Off by default.
    pub cloud: bool,
    pub token: Token,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            local: LOCAL.into(),
            remote: CLOUD.into(),
            cloud: false,
            token: Arc::new(|_| None),
        }
    }
}

/// A model ready to answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    /// It runs on this computer.
    pub local: bool,
    /// It was asked for by what it sees, and sees.
    vision: bool,
    /// It answers a screenshot and a request with one pixel, and holds no chat.
    points: bool,
    base: String,
}

/// An answer and what it cost.
pub struct Said {
    pub value: Value,
    /// The model that answered: what the server says it ran, never an alias
    /// when it says.
    pub name: String,
    pub ms: u64,
}

pub struct Models {
    pub config: Config,
    client: Client,
    /// Whether each model in memory takes pictures, as its engine said.
    sight: Mutex<HashMap<String, bool>>,
    /// The person turned the cloud on.
    cloud: AtomicBool,
    /// By all that was asked. The same asked again is not computed again, and
    /// one under way is waited for.
    had: Mutex<VecDeque<(u64, Slot)>>,
}

/// Why no model on this computer can be asked.
fn why(e: &anyhow::Error) -> String {
    let silent = e
        .downcast_ref::<reqwest::Error>()
        .is_some_and(reqwest::Error::is_connect);
    match silent {
        true => "Hanzo is not running on this computer".into(),
        false => format!("{e:#}"),
    }
}

/// Whether the address is this computer's own.
fn here(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) && u.username().is_empty()
    })
}

/// What a server said was wrong, in its own words.
fn reason(status: reqwest::StatusCode, body: &str) -> String {
    let said: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let text = [&said["error"]["message"], &said["error"], &said["message"]]
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or(body.trim());
    let text: String = text.chars().take(400).collect();
    format!("{} {text}", status.as_u16())
}

impl Models {
    pub fn new(config: Config) -> Result<Models> {
        // No proxy and no redirects: either would hand the screen to another host.
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(60))
            .build()
            .context("the model client could not be built")?;
        Ok(Models {
            cloud: AtomicBool::new(config.cloud),
            config,
            client,
            sight: Mutex::default(),
            had: Mutex::default(),
        })
    }

    pub fn set_cloud(&self, on: bool) {
        self.cloud.store(on, Ordering::SeqCst);
    }

    pub fn cloud(&self) -> bool {
        self.cloud.load(Ordering::SeqCst)
    }

    /// The place the answer to this question is kept.
    fn slot(&self, base: &str, body: &Value) -> Slot {
        let mut hasher = DefaultHasher::new();
        (base, body.to_string()).hash(&mut hasher);
        let key = hasher.finish();
        let mut had = super::held(&self.had);
        let slot = match had.iter().position(|(k, _)| *k == key) {
            Some(at) => had.remove(at).map(|(_, slot)| slot),
            None => None,
        }
        .unwrap_or_default();
        had.truncate(KEPT - 1);
        had.push_front((key, slot.clone()));
        slot
    }

    /// The one way out. An address that is not this computer's needs the cloud on.
    fn send(
        &self,
        base: &str,
        path: &str,
        body: Option<&Value>,
        hear: Option<Hear>,
    ) -> Result<(Value, Option<String>)> {
        let local = here(base);
        if !local && !self.cloud() {
            bail!("the cloud is off");
        }
        let url = format!("{}{path}", base.trim_end_matches('/'));
        let mut request = match body {
            Some(body) => self.client.post(url).json(body),
            None => self.client.get(url),
        };
        if let Some(token) = (self.config.token)(local) {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .map_err(|e| anyhow::Error::new(e.without_url()).context("no answer"))?;
        let status = response.status();
        if !status.is_success() {
            bail!("{}", reason(status, &response.text().unwrap_or_default()));
        }
        let ran = response
            .headers()
            .get("x-hanzo-rung")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let streamed = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("text/event-stream"));
        let value = match hear {
            Some(hear) if streamed => listen(BufReader::new(response), hear)?,
            _ => response
                .json()
                .map_err(|e| anyhow!("unreadable answer: {}", e.without_url()))?,
        };
        Ok((value, ran))
    }

    fn listed(&self, base: &str) -> Result<Vec<Value>> {
        Ok(self.send(base, "/models", None, None)?.0["data"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    /// The models that can be asked now. On this computer those are the ones in
    /// memory: naming any other would start a load.
    fn ready(&self, base: &str) -> Result<Vec<Model>> {
        let local = here(base);
        let ready: Vec<Model> = self
            .listed(base)?
            .iter()
            .filter(|m| !local || m["loaded"].as_bool() == Some(true))
            .filter_map(|m| {
                let name = m["id"].as_str()?.to_string();
                Some(Model {
                    vision: !local && (sees(m) || name == PREFERRED),
                    points: points(m),
                    name,
                    local,
                    base: base.to_string(),
                })
            })
            // In the cloud only our own models are asked.
            .filter(|m| local || m.name.to_ascii_lowercase().starts_with("zen"))
            .collect();
        if local {
            super::held(&self.sight).retain(|name, _| ready.iter().any(|m| m.name == *name));
        }
        Ok(ready)
    }

    /// Whether `model` takes pictures. What its engine loaded decides, not what
    /// it is called: a build without its vision weights still answers a picture,
    /// and makes the answer up. The engine is asked once for each model loaded.
    fn sighted(&self, model: &Model) -> Result<bool> {
        if !model.local {
            return Ok(model.vision);
        }
        if let Some(known) = super::held(&self.sight).get(&model.name) {
            return Ok(*known);
        }
        let (status, _) = self.send(&model.base, "/engine/status", None, None)?;
        let mut known = super::held(&self.sight);
        for now in status["active_models"].as_array().into_iter().flatten() {
            if let Some(name) = now["id"].as_str() {
                let accepts = now["accepts"].as_array();
                let sees = accepts.is_some_and(|a| a.iter().any(sight));
                known.insert(name.to_string(), sees);
            }
        }
        Ok(*known.entry(model.name.clone()).or_default())
    }

    /// Why no model is in memory: what has the GPU, where hanzod says.
    fn vacant(&self, base: &str) -> String {
        const BARE: &str = "no model is loaded on this computer";
        let url = format!("{}/research/runs?limit=20", base.trim_end_matches('/'));
        let runs: Option<Value> = (self.client.get(url).timeout(Duration::from_secs(1)).send())
            .ok()
            .and_then(|r| r.json().ok());
        let running = runs.as_ref().and_then(|runs| {
            let mut all = runs["data"].as_array()?.iter();
            all.find(|r| r["status"] == "running")?["benchmark"].as_str()
        });
        match running {
            Some(job) => format!("{BARE} while \"{job}\" runs on it"),
            None => BARE.into(),
        }
    }

    /// `zen7`, else the best one ready there.
    fn best(&self, base: &str, vision: bool) -> Result<Option<Model>> {
        let mut ready = self.ready(base)?;
        ready.retain(|m| !m.points);
        ready.sort_by_key(|m| rank(&m.name));
        for model in ready {
            if !vision || self.sighted(&model)? {
                return Ok(Some(model));
            }
        }
        Ok(None)
    }

    /// The model in this computer's memory, if there is one. The cloud is never
    /// used for what nobody asked.
    pub fn near(&self) -> Option<Model> {
        let base = self.config.local.as_str();
        here(base).then(|| self.best(base, false).ok()?)?
    }

    /// The model to use: `zen7`, else the best one ready.
    pub fn pick(&self, vision: bool) -> Result<Model> {
        let mut said = Vec::new();
        let mut bases = vec![self.config.local.as_str()];
        if self.cloud() {
            bases.push(self.config.remote.as_str());
        }
        for base in bases {
            match self.best(base, vision) {
                Ok(Some(model)) => return Ok(model),
                Ok(None) if vision => said.push("no model that sees pictures is loaded".into()),
                Ok(None) if here(base) => said.push(self.vacant(base)),
                Ok(None) => said.push("the cloud lists no Zen model".into()),
                Err(e) if here(base) => said.push(why(&e)),
                Err(e) => said.push(format!("the cloud gave {e:#}")),
            }
        }
        bail!(
            "This needs Zen, and {}. Built-in commands still work.",
            said.join("; ")
        )
    }

    /// The pointing model this computer has loaded, if any. The cloud is never
    /// asked for one.
    pub fn pointer(&self) -> Option<Model> {
        let base = self.config.local.as_str();
        if !here(base) {
            return None;
        }
        self.ready(base).ok()?.into_iter().find(|m| m.points)
    }

    /// The pixel of the picture at `url` to click for `instruction`. Asked
    /// under `/ai`, which hanzod hands to the engine whole.
    pub fn point(&self, model: &Model, url: &str, instruction: &str) -> Result<Said> {
        let body = json!({"model": model.name, "image": url, "instruction": instruction});
        let start = Instant::now();
        let (value, ran) = self
            .send(&model.base, "/ai/point", Some(&body), None)
            .map_err(|e| anyhow!("{} failed: {e:#}", model.name))?;
        Ok(Said {
            value,
            name: ran.unwrap_or_else(|| model.name.clone()),
            ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    /// One schema-bound answer.
    pub fn ask(
        &self,
        model: &Model,
        system: &str,
        user: Value,
        mut schema: Value,
        tokens: u32,
        hear: Option<Hear>,
    ) -> Result<Said> {
        if model.local {
            // No blanks between the parts of the answer: they only take time.
            schema["x-guidance"] = json!({"whitespace_flexible": false});
        }
        let form = json!({"response_format": {"type": "json_schema", "json_schema": {"name": "choice", "strict": true, "schema": schema}}});
        let said = self.complete(model, system, user, form, tokens, hear)?;
        let value = serde_json::from_str(said.content().trim())
            .map_err(|_| anyhow!("{} did not answer in the given form", model.name))?;
        Ok(Said {
            value,
            name: said.name,
            ms: said.ms,
        })
    }

    /// One token from `allowed`, and how sure the model was of it. The value is
    /// the text as it came, for a server that took no notice of the grammar.
    pub fn label(
        &self,
        model: &Model,
        system: &str,
        user: Value,
        allowed: &str,
    ) -> Result<(Said, f64)> {
        let form = json!({"grammar": {"type": "regex", "value": allowed}, "logprobs": true, "top_logprobs": 5});
        let said = self.complete(model, system, user, form, 1, None)?;
        let sure = said.answer["choices"][0]["logprobs"]["content"][0]["logprob"]
            .as_f64()
            .map_or(0.0, f64::exp);
        let value = Value::String(said.content().trim().to_string());
        Ok((
            Said {
                value,
                name: said.name,
                ms: said.ms,
            },
            sure,
        ))
    }

    /// Every question to a model goes through here.
    fn complete(
        &self,
        model: &Model,
        system: &str,
        user: Value,
        form: Value,
        tokens: u32,
        hear: Option<Hear>,
    ) -> Result<Answer> {
        let mut body = json!({
            "model": model.name,
            "temperature": 0,
            "max_tokens": tokens,
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        });
        if let Value::Object(extra) = form {
            for (key, value) in extra {
                body[key] = value;
            }
        }
        if model.local {
            body["enable_thinking"] = json!(false);
        }
        // How the answer comes does not change it.
        let slot = self.slot(&model.base, &body);
        let mut slot = super::held(&slot);
        if let Some((answer, name)) = slot.clone() {
            return Ok(Answer {
                answer,
                name,
                ms: 0,
            });
        }
        let bound = body.get("response_format").is_some();
        if hear.is_some() {
            body["stream"] = json!(true);
        }
        let start = Instant::now();
        let (answer, ran) = self
            .send(&model.base, "/chat/completions", Some(&body), hear)
            .map_err(|e| anyhow!("{} failed: {e:#}", model.name))?;
        let ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let Some(content) = answer["choices"][0]["message"]["content"].as_str() else {
            bail!("{} said nothing", model.name);
        };
        let name = ran.unwrap_or_else(|| model.name.clone());
        // An answer that cannot be read is asked for again.
        if !bound || serde_json::from_str::<Value>(content.trim()).is_ok() {
            *slot = Some((answer.clone(), name.clone()));
        }
        Ok(Answer { answer, name, ms })
    }
}

/// Is given the answer so far as it is written; `false` ends the writing.
pub type Hear<'a> = &'a mut dyn FnMut(&str) -> bool;

/// Collects a streamed completion into the shape of a whole one.
fn listen(stream: impl BufRead, hear: Hear) -> Result<Value> {
    let mut content = String::new();
    for line in stream.lines() {
        let line = line.map_err(|e| anyhow!("the answer broke off: {e}"))?;
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let part: Value = serde_json::from_str(data).map_err(|_| anyhow!("unreadable answer"))?;
        if let Some(more) = part["choices"][0]["delta"]["content"].as_str() {
            content.push_str(more);
            if let Some(words) = written(&content) {
                if !hear(&words) {
                    bail!("stopped");
                }
            }
        }
    }
    Ok(json!({"choices": [{"message": {"content": content}}]}))
}

/// The words of `{"answer": "...` that have arrived.
fn written(content: &str) -> Option<String> {
    let rest = content.split_once("\"answer\"")?.1;
    let rest = rest
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    let mut end = rest.len();
    let mut escaped = false;
    for (at, c) in rest.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => {
                end = at;
                break;
            }
            _ => {}
        }
    }
    // An escape cut in two waits for its other half.
    let whole = &rest[..end];
    (0..=6).find_map(|cut| {
        let text = whole.get(..whole.len().checked_sub(cut)?)?;
        serde_json::from_str(&format!("\"{text}\"")).ok()
    })
}

struct Answer {
    answer: Value,
    name: String,
    ms: u64,
}

impl Answer {
    fn content(&self) -> &str {
        self.answer["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or_default()
    }
}

/// Whether a modality is one of pictures.
fn sight(modality: &Value) -> bool {
    matches!(modality.as_str(), Some("vision" | "image"))
}

fn sees(model: &Value) -> bool {
    model["vision"].as_bool() == Some(true)
        || ["capabilities", "modalities", "input_modalities"]
            .iter()
            .any(|k| model[*k].as_array().is_some_and(|a| a.iter().any(sight)))
}

fn points(model: &Value) -> bool {
    model["modalities"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("point")))
}

fn rank(name: &str) -> u8 {
    let n = name.to_ascii_lowercase();
    if n == PREFERRED {
        0
    } else if n.starts_with("zen7") {
        1
    } else if n.starts_with("zen") {
        2
    } else {
        3
    }
}
