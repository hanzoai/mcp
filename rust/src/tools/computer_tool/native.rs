//! The computer tool over `hanzo-computer`, the same on every system. A
//! platform adds, as [`Extra`], what the crate's contract has no word for;
//! what it does not add is refused by name.

use anyhow::{anyhow, Context, Result};
use hanzo_computer::{Act, Button, Native, Rect, Shape, Status, Window};
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::{display, listing, NativeControl, Picture, PlatformInfo, WindowInfo};

fn absent<T>(what: &str) -> Result<T> {
    Err(anyhow!(
        "{what} is not supported on this system: native desktop control has no operation for it"
    ))
}

/// The longest one native call may take before the desktop is let go of it.
const ANSWER: Duration = Duration::from_secs(10);
/// The longest a look waits for a page to finish loading.
const LOAD: Duration = Duration::from_secs(4);

/// Linux does keys, drags and windows with acts; macOS and Windows still
/// through [`Extra`].
const ACTS: bool = cfg!(target_os = "linux");

pub trait Extra: Default + Send + Sync {
    fn platform_info(&self) -> PlatformInfo;
    /// Hold or release one key.
    fn key(&self, _key: &str, _down: bool) -> Result<()> {
        absent("holding or releasing a single key")
    }
    /// Drag with the right or middle button.
    fn drag(&self, _start: (i32, i32), _end: (i32, i32), _button: &str) -> Result<()> {
        absent("dragging with the right or middle button")
    }
    fn minimize_window(&self, _title: &str) -> Result<bool> {
        absent("minimizing a window")
    }
    fn maximize_window(&self, _title: &str) -> Result<bool> {
        absent("maximizing a window")
    }
    fn resize_window(&self, _title: &str, _width: i32, _height: i32) -> Result<bool> {
        absent("resizing a window")
    }
    fn move_window(&self, _title: &str, _x: i32, _y: i32) -> Result<bool> {
        absent("moving a window")
    }
    fn close_window(&self, _title: &str) -> Result<bool> {
        absent("closing a window")
    }
}

#[derive(Default)]
pub struct Control<P> {
    platform: P,
    /// Connected on first use, and again after a failure such as a permission
    /// that has since been granted.
    native: Slot<Box<dyn Native>>,
}

/// One connection to the desktop, one call at a time. A call that does not answer
/// in time takes the connection with it, and the next call makes its own.
struct Slot<N>(Mutex<Option<N>>);

impl<N> Default for Slot<N> {
    fn default() -> Self {
        Slot(Mutex::new(None))
    }
}

impl<N: Send + 'static> Slot<N> {
    fn run<T: Send + 'static>(
        &self,
        within: Duration,
        connect: fn() -> Result<N>,
        f: impl FnOnce(&mut N) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let held = slot.take();
        let (answer, answered) = sync_channel(1);
        thread::Builder::new()
            .name("desktop".into())
            .spawn(move || {
                let made = match held {
                    Some(native) => Ok(native),
                    None => connect(),
                };
                let _ = answer.send(match made {
                    Ok(mut native) => {
                        let out = f(&mut native);
                        (Some(native), out)
                    }
                    Err(e) => (None, Err(e)),
                });
            })
            .context("desktop thread")?;
        match answered.recv_timeout(within) {
            Ok((native, out)) => {
                *slot = native;
                out
            }
            Err(RecvTimeoutError::Timeout) => Err(anyhow!(
                "the desktop did not answer in {} s",
                within.as_secs_f32()
            )),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("the desktop call panicked")),
        }
    }
}

fn button(name: &str) -> Button {
    match name {
        "right" => Button::Right,
        "middle" => Button::Middle,
        _ => Button::Left,
    }
}

fn info(w: Window) -> WindowInfo {
    WindowInfo {
        app: Some(w.app),
        title: w.title,
        x: w.rect.x,
        y: w.rect.y,
        width: w.rect.w,
        height: w.rect.h,
    }
}

/// The window an app name or part of a title means.
fn named<'a>(windows: &'a [Window], wanted: &str) -> Option<&'a Window> {
    let wanted = wanted.to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    windows
        .iter()
        .find(|w| w.app.to_lowercase() == wanted)
        .or_else(|| {
            windows
                .iter()
                .find(|w| w.title.to_lowercase().contains(&wanted))
        })
        .or_else(|| {
            windows
                .iter()
                .find(|w| w.app.to_lowercase().contains(&wanted))
        })
}

impl<P: Extra> Control<P> {
    pub fn new() -> Self {
        Self::default()
    }

    fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut dyn Native) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.native
            .run(ANSWER, hanzo_computer::native, |n| f(n.as_mut()))
    }

    fn send(&self, act: Act) -> Result<()> {
        self.with(move |n| n.act(&act))
    }

    /// One act on the window a title means. False when none matches.
    fn on_window(
        &self,
        title: &str,
        act: impl FnOnce(&Window) -> Act + Send + 'static,
    ) -> Result<bool> {
        let title = title.to_string();
        self.with(move |n| {
            let windows = n.windows()?;
            match named(&windows, &title) {
                Some(w) => n.act(&act(w)).map(|()| true),
                None => Ok(false),
            }
        })
    }

    fn png(&self, rect: Option<Rect>, width: Option<u32>) -> Result<Picture> {
        let (shot, area) = self.with(move |n| {
            let rect = rect.or_else(|| {
                let screens = n.screens().ok()?;
                let front = n.windows().ok()?.into_iter().find(|w| w.focused).map(|w| w.rect);
                display(&screens, front, n.pointer().ok())
            });
            let shot = n.shot(rect)?;
            let area = match rect {
                Some(rect) => rect,
                None => {
                    let (w, h) = n.screen()?;
                    Rect { x: 0, y: 0, w, h }
                }
            };
            Ok((shot, area))
        })?;
        let shot = match width {
            Some(width) => shot.fit(width)?,
            None => shot,
        };
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, shot.w, shot.h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().context("png")?;
        writer.write_image_data(&shot.rgba).context("png")?;
        writer.finish().context("png")?;
        Ok(Picture { png: out, width: shot.w, height: shot.h, area })
    }
}

/// A window as text. A page still loading is waited for, at most `load`: the
/// desktop says when something changed.
fn read(n: &mut dyn Native, window: Option<u64>, find: Option<&str>, load: Duration) -> Result<String> {
    let mut tree = n.look(window)?;
    let id = tree.window.id;
    // What cannot be told of a window leaves its controls to be read.
    let mut status: Status = n.status(id).unwrap_or_default();
    if status.loading {
        let end = Instant::now() + load;
        while status.loading {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || n.wait(left).is_err() {
                break;
            }
            status = n.status(id).unwrap_or_default();
        }
        tree = n.look(Some(id))?;
    }
    // Menus are asked for only when something is looked for.
    let menus = match find {
        Some(_) => n.menu(Some(id)).unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(listing::listing(&tree, status, &menus, find))
}

impl<P: Extra> NativeControl for Control<P> {
    fn platform_info(&self) -> PlatformInfo {
        self.platform.platform_info()
    }

    fn mouse_position(&self) -> Result<(i32, i32)> {
        self.with(|n| n.pointer())
    }

    fn screen_size(&self) -> Result<(i32, i32)> {
        self.with(|n| n.screen())
    }

    fn look(&self, window: Option<u64>, find: Option<&str>) -> Result<String> {
        let find = find.map(str::to_string);
        self.with(move |n| read(n, window, find.as_deref(), LOAD))
    }

    fn help(&self, element: u64) -> Result<String> {
        self.with(move |n| n.help(element))
    }

    fn act(&self, act: &Act) -> Result<()> {
        self.send(act.clone())
    }

    fn click(&self, x: i32, y: i32, name: &str) -> Result<()> {
        self.send(Act::Click {
            x,
            y,
            button: button(name),
            count: 1,
        })
    }

    fn double_click(&self, x: i32, y: i32) -> Result<()> {
        self.send(Act::Click {
            x,
            y,
            button: Button::Left,
            count: 2,
        })
    }

    fn move_to(&self, x: i32, y: i32) -> Result<()> {
        self.send(Act::Move { x, y })
    }

    fn drag(&self, start_x: i32, start_y: i32, end_x: i32, end_y: i32, name: &str) -> Result<()> {
        let (from, to) = ((start_x, start_y), (end_x, end_y));
        let button = button(name);
        if button != Button::Left && !ACTS {
            return self.platform.drag(from, to, name);
        }
        self.send(Act::Drag { from, to, button })
    }

    fn scroll(&self, amount: i32, x: Option<i32>, y: Option<i32>) -> Result<()> {
        let (x, y) = match (x, y) {
            (Some(x), Some(y)) => (x, y),
            _ => self.mouse_position()?,
        };
        self.send(Act::Scroll {
            x,
            y,
            lines: amount,
            across: 0,
        })
    }

    fn key_down(&self, key: &str) -> Result<()> {
        if !ACTS {
            return self.platform.key(key, true);
        }
        self.send(Act::Hold {
            chord: vec![key.to_string()],
        })
    }

    fn key_up(&self, key: &str) -> Result<()> {
        if !ACTS {
            return self.platform.key(key, false);
        }
        self.send(Act::Release {
            chord: vec![key.to_string()],
        })
    }

    fn press(&self, key: &str) -> Result<()> {
        self.send(Act::Keys {
            chord: vec![key.to_string()],
        })
    }

    fn hotkey(&self, keys: &[String]) -> Result<()> {
        self.send(Act::Keys {
            chord: keys.to_vec(),
        })
    }

    fn type_char(&self, c: char) -> Result<()> {
        self.send(Act::Type {
            text: c.to_string(),
        })
    }

    fn type_text(&self, text: &str, interval: f64) -> Result<()> {
        if interval <= 0.0 {
            return self.send(Act::Type {
                text: text.to_string(),
            });
        }
        let pause = Duration::try_from_secs_f64(interval).context("interval")?;
        for c in text.replace("\r\n", "\n").chars() {
            self.type_char(c)?;
            thread::sleep(pause);
        }
        Ok(())
    }

    fn screenshot(&self, region: Option<&[i32]>, width: Option<u32>) -> Result<Picture> {
        let rect = match region {
            Some(&[x, y, w, h]) => Some(Rect { x, y, w, h }),
            Some(_) => return Err(anyhow!("region is [x, y, width, height]")),
            None => None,
        };
        self.png(rect, width)
    }

    fn get_pixel(&self, x: i32, y: i32) -> Result<(u8, u8, u8)> {
        let shot = self.with(move |n| n.shot(Some(Rect { x, y, w: 1, h: 1 })))?;
        match shot.rgba.as_slice() {
            [r, g, b, ..] => Ok((*r, *g, *b)),
            _ => Err(anyhow!("no pixel at ({x}, {y})")),
        }
    }

    fn get_active_window(&self) -> Result<WindowInfo> {
        self.with(|n| n.windows())?
            .into_iter()
            .find(|w| w.focused)
            .map(info)
            .ok_or_else(|| anyhow!("no window has the keyboard"))
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(self.with(|n| n.windows())?.into_iter().map(info).collect())
    }

    fn focus_window(&self, title: &str) -> Result<bool> {
        self.on_window(title, |w| Act::Focus { window: w.id })
    }

    fn minimize_window(&self, title: &str) -> Result<bool> {
        if !ACTS {
            return self.platform.minimize_window(title);
        }
        self.on_window(title, |w| Act::Shape {
            window: w.id,
            shape: Shape::Minimized,
        })
    }

    fn maximize_window(&self, title: &str) -> Result<bool> {
        if !ACTS {
            return self.platform.maximize_window(title);
        }
        self.on_window(title, |w| Act::Shape {
            window: w.id,
            shape: Shape::Maximized,
        })
    }

    fn resize_window(&self, title: &str, width: i32, height: i32) -> Result<bool> {
        if !ACTS {
            return self.platform.resize_window(title, width, height);
        }
        self.on_window(title, move |w| Act::Place {
            window: w.id,
            rect: Rect {
                w: width,
                h: height,
                ..w.rect
            },
        })
    }

    fn move_window(&self, title: &str, x: i32, y: i32) -> Result<bool> {
        if !ACTS {
            return self.platform.move_window(title, x, y);
        }
        self.on_window(title, move |w| Act::Place {
            window: w.id,
            rect: Rect { x, y, ..w.rect },
        })
    }

    fn close_window(&self, title: &str) -> Result<bool> {
        if !ACTS {
            return self.platform.close_window(title);
        }
        self.on_window(title, |w| Act::Close { window: w.id })
    }

    fn open_app(&self, app: &str) -> Result<bool> {
        self.send(Act::Open {
            target: app.to_string(),
        })
        .map(|()| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hanzo_computer::{Element, Screen, Shot, Tree, Word};
    use std::sync::mpsc;
    use std::time::Instant;

    /// A page that loads until something has changed twice.
    #[derive(Default)]
    struct Loading {
        waits: u32,
        looks: u32,
        menus: u32,
    }

    impl Native for Loading {
        fn windows(&mut self) -> Result<Vec<Window>> {
            Ok(Vec::new())
        }
        fn look(&mut self, _: Option<u64>) -> Result<Tree> {
            self.looks += 1;
            let title = format!("read {}", self.looks);
            let window = Window { id: 3, pid: 1, app: "web".into(), title, rect: Rect::default(), focused: true };
            Ok(Tree { window, elements: Vec::new() })
        }
        fn terminals(&mut self) -> Result<Vec<Element>> {
            absent("terminals")
        }
        fn text(&mut self, _: u64, _: usize) -> Result<String> {
            absent("text")
        }
        fn act(&mut self, _: &Act) -> Result<()> {
            absent("acting")
        }
        fn menu(&mut self, _: Option<u64>) -> Result<Vec<Element>> {
            self.menus += 1;
            Ok(Vec::new())
        }
        fn status(&mut self, _: u64) -> Result<Status> {
            Ok(Status { loading: self.waits < 2, ..Status::default() })
        }
        fn shot(&mut self, _: Option<Rect>) -> Result<Shot> {
            absent("capture")
        }
        fn read(&mut self, _: Option<Rect>) -> Result<Vec<Word>> {
            absent("reading")
        }
        fn screen(&mut self) -> Result<(i32, i32)> {
            absent("the screen")
        }
        fn screens(&mut self) -> Result<Vec<Screen>> {
            absent("screens")
        }
        fn over(&mut self, _: i32, _: i32) -> Result<Option<u64>> {
            absent("over")
        }
        fn pointer(&mut self) -> Result<(i32, i32)> {
            absent("the pointer")
        }
        fn idle(&mut self) -> Result<Duration> {
            absent("idle")
        }
        fn wait(&mut self, _: Duration) -> Result<bool> {
            self.waits += 1;
            Ok(true)
        }
    }

    #[test]
    fn a_loading_page_is_waited_for_and_read_again() {
        let mut page = Loading::default();
        let text = read(&mut page, None, None, Duration::from_secs(1)).unwrap();
        assert_eq!((page.waits, page.looks, page.menus), (2, 2, 0));
        assert!(text.contains("read 2") && !text.contains("still loading"), "{text}");
        let mut page = Loading::default();
        let text = read(&mut page, None, Some("x"), Duration::ZERO).unwrap();
        assert_eq!((page.waits, page.menus), (0, 1));
        assert!(text.contains("still loading"), "{text}");
    }

    #[test]
    fn a_stuck_call_ends_and_the_next_one_runs() {
        let slot: Slot<u32> = Slot::default();
        let connect = || Ok(1);
        let within = Duration::from_millis(100);
        slot.run(within, connect, |n| {
            *n = 7;
            Ok(())
        })
        .unwrap();
        let (release, held) = mpsc::channel::<()>();
        let start = Instant::now();
        let stuck = slot.run(within, connect, move |_| {
            let _ = held.recv();
            Ok(())
        });
        assert!(stuck.unwrap_err().to_string().contains("did not answer"));
        assert!(start.elapsed() >= within);
        // A new connection: the stuck one went with its call.
        assert_eq!(slot.run(within, connect, |n| Ok(*n)).unwrap(), 1);
        drop(release);
    }
}
