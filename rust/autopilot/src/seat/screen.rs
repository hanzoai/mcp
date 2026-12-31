//! The computer seen and driven from elsewhere. What changed is the desktop's
//! `damage`, what it looks like the [`Canvas`], how it is packed a [`View`], and
//! who is watching the list here. Input goes on a connection kept warm. Neither
//! goes through the pilot's planning.

use crate::pilot::{Pilot, Snapshot};
use crate::{Act, Native, Rect, Window};
use anyhow::Result;
use hanzo_computer::canvas::Canvas;
use hanzo_computer::Button;
use hanzo_fleet::{Part, View};
use serde_json::{json, Value};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Connects to the desktop. Each of the two threads has its own.
pub type Desk = Arc<dyn Fn() -> Result<Box<dyn Native>> + Send + Sync>;
/// Takes the response payload.
pub(super) type Reply = Box<dyn FnOnce(Vec<u8>) + Send>;
/// Sends one pushed view; false when the connection is gone.
pub(super) type Push = Box<dyn Fn(Vec<u8>) -> bool + Send>;
/// A watcher: the number of its connection, and its name on it.
pub(super) type Who = (u64, String);

/// At most this often is a picture taken: thirty a second.
const EVERY: Duration = Duration::from_millis(33);
/// The longest one wait on the desktop, so a new watcher and the seat's own
/// state are seen soon. Nobody waiting for news, nothing waits.
const SLICE: Duration = Duration::from_millis(30);
/// Not every change is announced, so a watched screen is compared whole this
/// often.
const SWEEP: Duration = Duration::from_secs(2);
/// At most this often are the windows listed.
const LISTED: Duration = Duration::from_millis(250);
/// Watchers at once.
const WATCHERS: usize = 16;
/// Areas beyond this many become the one that holds them all.
const AREAS: usize = 16;

struct Watcher {
    who: Who,
    /// The number of the picture it holds.
    have: u64,
    /// The long edge of its picture, at most.
    edge: u32,
    /// How things stood when it was last told.
    said: Value,
    /// Something is on its way to it and not yet `seen`.
    flying: bool,
    /// The answer to its `watch`, until given.
    first: Option<Reply>,
    push: Push,
}

enum Told {
    Watch(Watcher),
    Seen(Who),
    Gone(Who),
    /// A connection closed.
    Left(u64),
}

/// The watching side: who watches is told to it, and it pushes the news.
pub(super) struct Eyes(Sender<Told>);

impl Eyes {
    /// `state` is how the seat stands, apart from the screen.
    pub(super) fn start(state: impl Fn() -> Value + Send + 'static, desk: Desk) -> Result<Eyes> {
        let (sender, told) = channel();
        std::thread::Builder::new()
            .name("watch".into())
            .spawn(move || look(&state, &desk, &told))?;
        Ok(Eyes(sender))
    }

    /// Watches anew, holding picture number `have`, or 0 for none.
    pub(super) fn watch(&self, who: Who, have: u64, edge: u32, first: Reply, push: Push) {
        self.tell(Told::Watch(Watcher {
            who,
            have,
            edge,
            said: Value::Null,
            flying: false,
            first: Some(first),
            push,
        }));
    }

    /// What was last pushed to `who` has been taken.
    pub(super) fn seen(&self, who: Who) {
        self.tell(Told::Seen(who));
    }

    pub(super) fn gone(&self, who: Who) {
        self.tell(Told::Gone(who));
    }

    pub(super) fn left(&self, line: u64) {
        self.tell(Told::Left(line));
    }

    fn tell(&self, told: Told) {
        // The thread ends only with the seat, and then nobody is answered.
        let _ = self.0.send(told);
    }
}

/// What the seat holds, as a watcher sees it.
pub(super) fn state(now: &Snapshot) -> Value {
    let held: Vec<Value> = now.pending.iter().map(super::held).collect();
    json!({"mode": now.mode, "paused": now.paused.is_some(), "held": held})
}

/// What has been seen of the desktop.
#[derive(Default)]
struct Sight {
    canvas: Option<Canvas>,
    windows: Vec<Window>,
    /// Where something was drawn since the last picture.
    drawn: Vec<Rect>,
    /// The whole screen is to be compared.
    stale: bool,
    taken: Option<Instant>,
    swept: Option<Instant>,
    listed: Option<Instant>,
}

/// A number no picture of an earlier seat or screen has reached.
fn born(after: u64) -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    now.max(after + 1)
}

/// The same area in few rectangles.
fn few(areas: &mut Vec<Rect>) {
    if areas.len() <= AREAS {
        return;
    }
    let all = areas.iter().fold(areas[0], |a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect {
            x,
            y,
            w: (a.x + a.w).max(b.x + b.w) - x,
            h: (a.y + a.h).max(b.y + b.h) - y,
        }
    });
    *areas = vec![all];
}

impl Sight {
    /// Takes the pixels of what was drawn into the canvas.
    fn take(&mut self, native: &mut dyn Native) -> Result<()> {
        self.taken = Some(Instant::now());
        let (w, h) = native.screen()?;
        let size = (w.max(0) as u32, h.max(0) as u32);
        let whole = Rect { x: 0, y: 0, w, h };
        let at = self.canvas.as_ref().map_or(0, Canvas::at);
        if self.canvas.as_ref().is_none_or(|c| c.size() != size) {
            self.canvas = Some(Canvas::new(size.0, size.1, born(at)));
            self.stale = true;
        }
        if std::mem::take(&mut self.stale) || self.swept.is_none_or(|at| at.elapsed() >= SWEEP) {
            self.drawn = vec![whole];
            self.swept = Some(Instant::now());
        }
        let Some(canvas) = self.canvas.as_mut() else {
            return Ok(());
        };
        for area in self.drawn.drain(..) {
            let (x, y) = (area.x.max(0), area.y.max(0));
            let part = Rect {
                x,
                y,
                w: (area.x + area.w).min(w) - x,
                h: (area.y + area.h).min(h) - y,
            };
            if part.w > 0 && part.h > 0 {
                let shot = native.shot(Some(part))?;
                canvas.paint(part, &shot);
            }
        }
        if self.listed.is_none_or(|at| at.elapsed() >= LISTED) {
            self.windows = native.windows()?;
            self.listed = Some(Instant::now());
        }
        Ok(())
    }

    /// Gives each watcher that can take it the next thing it lacks: how things
    /// stand when that changed, else what changed of the picture.
    fn show(&self, mut seat: Value, watchers: &mut Vec<Watcher>) -> Result<()> {
        let Some(canvas) = &self.canvas else {
            return Ok(());
        };
        let (w, h) = canvas.size();
        seat["windows"] = json!(self.windows);
        seat["screen"] = json!({"x": 0, "y": 0, "w": w, "h": h});
        let mut gone = Vec::new();
        for watcher in watchers.iter_mut() {
            if let Some(first) = watcher.first.take() {
                watcher.said = seat.clone();
                first(super::envelope(Ok(seat.clone())));
            }
            if watcher.flying {
                continue;
            }
            let payload = if watcher.said != seat {
                watcher.said = seat.clone();
                View::Seat(seat.clone()).write(&[])
            } else {
                let mut areas = canvas.since(watcher.have);
                if areas.is_empty() {
                    continue;
                }
                few(&mut areas);
                let (mut parts, mut pictures) = (Vec::new(), Vec::new());
                for area in areas {
                    let (rect, jpeg) = canvas.pack(area, watcher.edge)?;
                    parts.push(Part {
                        x: rect.x as u32,
                        y: rect.y as u32,
                        w: rect.w as u32,
                        h: rect.h as u32,
                        len: u32::try_from(jpeg.len())?,
                    });
                    pictures.extend(jpeg);
                }
                watcher.have = canvas.at();
                let (w, h) = canvas.scaled(watcher.edge);
                let at = canvas.at();
                View::Frame { at, w, h, parts }.write(&pictures)
            };
            watcher.flying = true;
            if !(watcher.push)(payload) {
                gone.push(watcher.who.clone());
            }
        }
        watchers.retain(|w| !gone.contains(&w.who));
        Ok(())
    }
}

fn hear(told: Told, watchers: &mut Vec<Watcher>, sight: &mut Sight) {
    match told {
        Told::Watch(mut new) => {
            // What was pushed and not yet taken stays on its way: watching again
            // puts no second picture beside it.
            new.flying = watchers.iter().any(|w| w.who == new.who && w.flying);
            watchers.retain(|w| w.who != new.who);
            if watchers.len() < WATCHERS {
                watchers.push(new);
                sight.stale = true;
            } else if let Some(first) = new.first.take() {
                first(super::envelope(Err("too many are watching already".into())));
            }
        }
        Told::Seen(who) => {
            for watcher in watchers.iter_mut().filter(|w| w.who == who) {
                watcher.flying = false;
            }
        }
        Told::Gone(who) => watchers.retain(|w| w.who != who),
        Told::Left(line) => watchers.retain(|w| w.who.0 != line),
    }
}

fn look(state: &dyn Fn() -> Value, desk: &Desk, told: &Receiver<Told>) {
    let mut native: Option<Box<dyn Native>> = None;
    let mut sight = Sight::default();
    let mut watchers: Vec<Watcher> = Vec::new();
    let waiting = |watchers: &[Watcher]| watchers.iter().all(|w| w.flying);
    loop {
        // Nobody can be sent anything: nothing is read until that changes.
        if waiting(&watchers) {
            match told.recv() {
                Ok(t) => hear(t, &mut watchers, &mut sight),
                Err(_) => return,
            }
        }
        loop {
            match told.try_recv() {
                Ok(t) => hear(t, &mut watchers, &mut sight),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        // What an earlier picture already owes someone goes before any wait.
        if !sight.stale || watchers.iter().any(|w| w.first.is_some()) {
            if let Err(e) = sight.show(state(), &mut watchers) {
                fail(&mut watchers, &e.to_string());
            }
        }
        if waiting(&watchers) {
            continue;
        }
        if native.is_none() {
            native = match desk() {
                Ok(connected) => Some(connected),
                Err(e) => {
                    fail(&mut watchers, &e.to_string());
                    continue;
                }
            };
            sight.stale = true;
        }
        let Some(eye) = native.as_mut() else { continue };
        let swept = sight.swept.is_some_and(|at| at.elapsed() < SWEEP);
        if !sight.stale && sight.drawn.is_empty() && swept {
            match eye.damage(SLICE) {
                Ok(areas) => sight.drawn = areas,
                Err(_) => {
                    sight.stale = true;
                    std::thread::sleep(SLICE);
                }
            }
            few(&mut sight.drawn);
        }
        if sight.stale || !sight.drawn.is_empty() || !swept {
            // Too soon after the last picture, a change waits its turn.
            let due = sight
                .taken
                .map_or(Duration::ZERO, |at| EVERY.saturating_sub(at.elapsed()));
            if !due.is_zero() {
                match told.recv_timeout(due) {
                    Ok(t) => {
                        hear(t, &mut watchers, &mut sight);
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            if let Err(e) = sight.take(eye.as_mut()) {
                fail(&mut watchers, &e.to_string());
                native = None;
                continue;
            }
        }
        if let Err(e) = sight.show(state(), &mut watchers) {
            fail(&mut watchers, &e.to_string());
        }
    }
}

fn fail(watchers: &mut Vec<Watcher>, why: &str) {
    for watcher in watchers.drain(..) {
        match watcher.first {
            Some(first) => first(super::envelope(Err(why.to_string()))),
            None => {
                (watcher.push)(View::Gone(why.to_string()).write(&[]));
            }
        }
    }
}

/// The acting side: acts in the order they arrive, on one connection.
pub(super) struct Hands(Sender<(String, Value, Reply)>);

impl Hands {
    pub(super) fn start(pilot: Arc<Pilot>, desk: Desk) -> Result<Hands> {
        let (sender, asked) = channel();
        std::thread::Builder::new()
            .name("input".into())
            .spawn(move || act(&pilot, &desk, &asked))?;
        Ok(Hands(sender))
    }

    /// Whether `action` is input, which this side takes.
    pub(super) fn does(action: &str) -> bool {
        matches!(
            action,
            "click"
                | "double_click"
                | "right_click"
                | "move"
                | "scroll"
                | "type"
                | "press"
                | "hotkey"
                | "focus_window"
        )
    }

    pub(super) fn send(&self, action: String, args: Value, to: Reply) {
        let _ = self.0.send((action, args, to));
    }
}

fn act(pilot: &Pilot, desk: &Desk, asked: &Receiver<(String, Value, Reply)>) {
    // Connected before the first act, so no act waits for it.
    let mut native = desk().ok();
    while let Ok((action, args, to)) = asked.recv() {
        let done = (|| -> Result<(), String> {
            // While the system's question is up nothing is sent, so no act can
            // press its buttons.
            if pilot.asking() {
                return Err("a question is waiting on this computer's screen".into());
            }
            if native.is_none() {
                native = Some(desk().map_err(|e| e.to_string())?);
            }
            let Some(hand) = native.as_mut() else {
                return Err("the desktop cannot be reached".into());
            };
            let act = input(hand.as_mut(), &action, &args)?;
            hand.act(&act).map_err(|e| e.to_string())
        })();
        to(super::envelope(done.map(|()| json!({}))));
    }
}

/// The act an action and its arguments name. Points are the desktop's.
fn input(native: &mut dyn Native, action: &str, args: &Value) -> Result<Act, String> {
    let number = |key: &str| {
        args.get(key)
            .and_then(Value::as_f64)
            .map(|n| n.round() as i32)
            .ok_or_else(|| format!("`{key}` is a number"))
    };
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("`{key}` is text"))
    };
    let click = |button, count| -> Result<Act, String> {
        Ok(Act::Click {
            x: number("x")?,
            y: number("y")?,
            button,
            count,
        })
    };
    Ok(match action {
        "click" => {
            let button = match args.get("button").and_then(Value::as_str) {
                None | Some("left") => Button::Left,
                Some("right") => Button::Right,
                Some("middle") => Button::Middle,
                Some(other) => return Err(format!("`{other}` is not a button")),
            };
            click(button, 1)?
        }
        "double_click" => click(Button::Left, 2)?,
        "right_click" => click(Button::Right, 1)?,
        "move" => Act::Move {
            x: number("x")?,
            y: number("y")?,
        },
        "scroll" => Act::Scroll {
            x: number("x")?,
            y: number("y")?,
            lines: number("amount")?,
            across: 0,
        },
        "type" => Act::Type {
            text: text("text")?,
        },
        "press" => Act::Keys {
            chord: vec![text("key")?],
        },
        "hotkey" => Act::Keys {
            chord: args
                .get("keys")
                .and_then(Value::as_array)
                .and_then(|keys| {
                    keys.iter()
                        .map(|k| k.as_str().map(str::to_string))
                        .collect()
                })
                .ok_or("`keys` is a list of key names")?,
        },
        "focus_window" => {
            let windows = native.windows().map_err(|e| e.to_string())?;
            let id = args.get("id").and_then(Value::as_u64);
            let title = args.get("title").and_then(Value::as_str);
            let found = windows.iter().find(|w| match (id, title) {
                (Some(id), _) => w.id == id,
                (None, Some(title)) => w.title == title || w.app == title,
                (None, None) => false,
            });
            Act::Focus {
                window: found.ok_or("there is no such window")?.id,
            }
        }
        _ => return Err(format!("the seat does not do `{action}`")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Element, Tree};
    use hanzo_computer::Shot;
    use std::sync::Mutex;

    const W: i32 = 640;
    const H: i32 = 480;
    const SOON: Duration = Duration::from_secs(10);
    const QUIET: Duration = Duration::from_millis(400);

    /// A screen in memory: each pixel one value, and where it was drawn on.
    #[derive(Clone)]
    struct Glass(Arc<Mutex<(Vec<u8>, Vec<Rect>)>>);

    impl Glass {
        fn new() -> Glass {
            let pixels = vec![30; (W * H) as usize];
            Glass(Arc::new(Mutex::new((pixels, Vec::new()))))
        }

        /// Draws one character cell.
        fn draw(&self, x: i32, y: i32, value: u8) {
            let mut glass = self.0.lock().unwrap();
            for line in y..y + 20 {
                let from = (line * W + x) as usize;
                glass.0[from..from + 10].fill(value);
            }
            glass.1.push(Rect { x, y, w: 10, h: 20 });
        }
    }

    impl Native for Glass {
        fn damage(&mut self, within: Duration) -> Result<Vec<Rect>> {
            let drawn = std::mem::take(&mut self.0.lock().unwrap().1);
            if drawn.is_empty() {
                std::thread::sleep(within);
            }
            Ok(drawn)
        }
        fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
            let r = rect.unwrap_or(Rect {
                x: 0,
                y: 0,
                w: W,
                h: H,
            });
            let glass = self.0.lock().unwrap();
            let mut rgba = Vec::new();
            for y in r.y..r.y + r.h {
                for x in r.x..r.x + r.w {
                    let v = glass.0[(y * W + x) as usize];
                    rgba.extend([v, v, v, 255]);
                }
            }
            Ok(Shot {
                w: r.w as u32,
                h: r.h as u32,
                rgba,
            })
        }
        fn screen(&mut self) -> Result<(i32, i32)> {
            Ok((W, H))
        }
        fn windows(&mut self) -> Result<Vec<Window>> {
            Ok(Vec::new())
        }
        fn wait(&mut self, _: Duration) -> Result<bool> {
            Ok(false)
        }
        fn look(&mut self, _: Option<u64>) -> Result<Tree> {
            Err(anyhow::anyhow!("a screen only"))
        }
        fn terminals(&mut self) -> Result<Vec<Element>> {
            Ok(Vec::new())
        }
        fn text(&mut self, _: u64, _: usize) -> Result<String> {
            Ok(String::new())
        }
        fn act(&mut self, _: &Act) -> Result<()> {
            Ok(())
        }
        fn menu(&mut self, _: Option<u64>) -> Result<Vec<Element>> {
            Ok(Vec::new())
        }
        fn read(&mut self, _: Option<Rect>) -> Result<Vec<hanzo_computer::Word>> {
            Ok(Vec::new())
        }
        fn screens(&mut self) -> Result<Vec<hanzo_computer::Screen>> {
            Ok(Vec::new())
        }
        fn over(&mut self, _: i32, _: i32) -> Result<Option<u64>> {
            Ok(None)
        }
        fn pointer(&mut self) -> Result<(i32, i32)> {
            Ok((0, 0))
        }
        fn idle(&mut self) -> Result<Duration> {
            Ok(Duration::ZERO)
        }
    }

    fn eyes(glass: &Glass) -> Eyes {
        let glass = glass.clone();
        let desk: Desk = Arc::new(move || Ok(Box::new(glass.clone()) as Box<dyn Native>));
        Eyes::start(|| json!({"mode": "manual"}), desk).unwrap()
    }

    /// One watcher: its answer, and what is pushed to it.
    fn watch(eyes: &Eyes, name: &str) -> (Who, Receiver<Vec<u8>>) {
        let who = (1, name.to_string());
        let (first, answered) = channel();
        let (push, pushed) = channel();
        eyes.watch(
            who.clone(),
            0,
            u32::MAX,
            Box::new(move |p| drop(first.send(p))),
            Box::new(move |p| push.send(p).is_ok()),
        );
        let answer: Value = serde_json::from_slice(&answered.recv_timeout(SOON).unwrap()).unwrap();
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["data"]["mode"], "manual");
        assert_eq!(answer["data"]["screen"]["w"], W);
        (who, pushed)
    }

    fn parts(pushed: &Receiver<Vec<u8>>) -> Vec<Part> {
        let payload = pushed.recv_timeout(SOON).expect("a view");
        match View::read(&payload) {
            Some((View::Frame { parts, .. }, pictures)) => {
                let length: u32 = parts.iter().map(|p| p.len).sum();
                assert_eq!(length as usize, pictures.len());
                parts
            }
            other => panic!("not a frame: {other:?}"),
        }
    }

    fn small(parts: &[Part]) -> bool {
        matches!(parts, [p] if p.w <= 64 && p.h <= 64)
    }

    #[test]
    fn the_first_watch_gets_the_whole_picture_then_only_what_changes() {
        let glass = Glass::new();
        let eyes = eyes(&glass);
        let (who, pushed) = watch(&eyes, "one");
        let whole = parts(&pushed);
        assert!(
            matches!(whole[..], [p] if (p.x, p.y, p.w, p.h) == (0, 0, W as u32, H as u32)),
            "{whole:?}"
        );
        eyes.seen(who.clone());
        // Nothing changed, nothing sent, even past a whole comparison.
        assert!(pushed.recv_timeout(SWEEP + QUIET).is_err());
        glass.draw(100, 100, 200);
        let changed = parts(&pushed);
        assert!(small(&changed), "{changed:?}");
        eyes.seen(who);
        assert!(pushed.recv_timeout(QUIET).is_err());
    }

    #[test]
    fn watching_again_adds_nothing_to_what_is_on_its_way() {
        let glass = Glass::new();
        let eyes = eyes(&glass);
        let (who, pushed) = watch(&eyes, "one");
        parts(&pushed);
        // Watched again, as for another size, with that picture not yet taken.
        let (_, again) = watch(&eyes, "one");
        assert!(again.recv_timeout(QUIET).is_err());
        eyes.seen(who);
        let whole = parts(&again);
        assert!(
            matches!(whole[..], [p] if (p.w, p.h) == (W as u32, H as u32)),
            "{whole:?}"
        );
    }

    #[test]
    fn a_slow_watcher_skips_to_the_joined_area_and_nothing_queues_for_it() {
        let glass = Glass::new();
        let eyes = eyes(&glass);
        let (slow, late) = watch(&eyes, "slow");
        let (quick, pushed) = watch(&eyes, "quick");
        parts(&late);
        parts(&pushed);
        eyes.seen(quick.clone());
        for value in [90, 150, 210] {
            glass.draw(100, 100, value);
            assert!(small(&parts(&pushed)));
            eyes.seen(quick.clone());
        }
        // Three changes on, one thing was sent to the slow one and nothing waits.
        assert!(late.try_recv().is_err());
        eyes.seen(slow.clone());
        let joined = parts(&late);
        assert!(small(&joined), "{joined:?}");
        eyes.seen(slow);
        assert!(late.recv_timeout(QUIET).is_err());
    }
}
