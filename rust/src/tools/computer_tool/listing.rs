//! A window as a model reads it: its controls and text in reading order, one to
//! a line. A control's line starts with its id, a line of text is indented, and
//! `#` says what holds the lines under it.

use hanzo_computer::{Element, Role, Status, Tree};

/// The most one listing says, in characters.
const BUDGET: usize = 12_000;
/// The most of one name or value.
const LONG: usize = 500;
/// The lines shown before and after each that `find` matched.
const AROUND: usize = 2;

/// The listing of `tree`. With `find`, the lines that hold every word of it,
/// each with a little of what is around, and the `menus` commands that do.
pub fn listing(tree: &Tree, status: Status, menus: &[Element], find: Option<&str>) -> String {
    let words: Vec<String> = find.unwrap_or_default().split_whitespace().map(str::to_lowercase).collect();
    let window = &tree.window;
    let mut head = vec![
        format!("App: {}", line(&window.app)),
        format!("Window: {} (window {})", line(&window.title), window.id),
    ];
    if status.loading {
        head.push("The page is still loading: this may be the old page or part of the new one. Look again.".into());
    }
    match (status.above, status.below) {
        (true, true) => head.push("There is more above and below: scroll to see it.".into()),
        (true, false) => head.push("There is more above: scroll up to see it.".into()),
        (false, true) => head.push("There is more below: scroll down to see it.".into()),
        (false, false) => {}
    }
    let mut out = Page::new(head);

    // Without `find`, what is on the screen.
    let shown = |e: &&Element| !words.is_empty() || e.showing || e.focused;
    let elements: Vec<&Element> = tree.elements.iter().filter(shown).collect();
    let body = lines(&elements);
    let away = tree.elements.len() - elements.len();
    if words.is_empty() {
        if body.is_empty() {
            out.note("The window shows no controls and no text.".into());
        }
        let left = out.all(&body);
        if left > 0 {
            out.note(format!("[{left} more lines left out: look with `find` to search them all.]"));
        }
        if away > 0 {
            out.note(format!("[{away} more are off the screen: scroll, or look with `find`.]"));
        }
        return out.text();
    }

    let wanted = line(find.unwrap_or_default());
    let holds = |text: &str| {
        let text = text.to_lowercase();
        words.iter().all(|w| text.contains(w))
    };
    let mut found: Vec<String> = Vec::new();
    let mut next = 0;
    for (at, hit) in body.iter().enumerate() {
        if !holds(said(hit)) {
            continue;
        }
        let from = at.saturating_sub(AROUND).max(next);
        let to = (at + AROUND + 1).min(body.len());
        if from < to {
            if !found.is_empty() && from > next {
                found.push("...".into());
            }
            found.extend_from_slice(&body[from..to]);
            next = to;
        }
    }
    let commands: Vec<String> = menus
        .iter()
        .map(|e| {
            let mut path = e.within.clone();
            path.push(e.name.clone());
            let mut text = format!("[{}] menu command {}", e.id, quoted(&path.join(" > ")));
            if e.on == Some(true) {
                text.push_str(" (on)");
            }
            if !e.enabled {
                text.push_str(" (disabled)");
            }
            text
        })
        .filter(|text| holds(said(text)))
        .collect();
    if found.is_empty() && commands.is_empty() {
        out.note(format!("Nothing in this window says {}.", quoted(&wanted)));
        return out.text();
    }
    let mut left = 0;
    if !found.is_empty() {
        out.note(format!("Around {}:", quoted(&wanted)));
        left += out.all(&found);
    }
    if !commands.is_empty() {
        out.note("In the menus:".into());
        left += out.all(&commands);
    }
    if left > 0 {
        out.note(format!("[{left} more lines left out: find something more exact.]"));
    }
    out.text()
}

/// The listing so far, and how much of the budget it has used.
struct Page {
    lines: Vec<String>,
    used: usize,
}

/// Room kept for the closing notes.
const NOTES: usize = 200;

impl Page {
    fn new(head: Vec<String>) -> Self {
        let used = head.iter().map(|l| l.chars().count() + 1).sum();
        Page { lines: head, used }
    }

    fn note(&mut self, text: String) {
        self.used += text.chars().count() + 1;
        self.lines.push(text);
    }

    /// Adds lines while there is room; how many there was none for.
    fn all(&mut self, lines: &[String]) -> usize {
        for (at, line) in lines.iter().enumerate() {
            if self.used + line.chars().count() + 1 > BUDGET - NOTES {
                return lines.len() - at;
            }
            self.note(line.clone());
        }
        0
    }

    fn text(self) -> String {
        self.lines.join("\n")
    }
}

/// What a line says, without the id it starts with.
fn said(line: &str) -> &str {
    match line.strip_prefix('[').and_then(|l| l.split_once("] ")) {
        Some((_, rest)) => rest,
        None => line,
    }
}

/// One line of it: what was read can break no line, and is not endless.
fn line(text: &str) -> String {
    let mut out = String::new();
    for word in text.split(|c: char| c.is_whitespace() || c.is_control()) {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if let Some((end, _)) = out.char_indices().nth(LONG) {
            out.truncate(end);
            out.push_str("...");
            break;
        }
    }
    out
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", line(text).replace('"', "'"))
}

fn role(role: Role) -> &'static str {
    match role {
        Role::Button => "button",
        Role::Link => "link",
        Role::Field => "field",
        Role::Check => "checkbox",
        Role::Radio => "radio",
        Role::Menu => "menu",
        Role::Item => "item",
        Role::Tab => "tab",
        Role::Slider => "slider",
        Role::Image => "image",
        Role::Text => "text",
        Role::Terminal => "terminal",
        Role::Other => "element",
    }
}

fn control(e: &Element) -> String {
    let name = line(&e.name);
    let mut out = format!("[{}] {}", e.id, role(e.role));
    if !name.is_empty() {
        out.push(' ');
        out.push_str(&quoted(&name));
    }
    let toggle = matches!(e.role, Role::Check | Role::Radio | Role::Tab);
    if let Some(value) = e.value.as_deref().filter(|v| !toggle && !e.secret && !v.is_empty()) {
        if line(value) != name {
            out.push_str(": ");
            out.push_str(&quoted(value));
        }
    }
    match e.on {
        Some(true) => out.push_str(" (on)"),
        Some(false) => out.push_str(" (off)"),
        None => {}
    }
    for (is, state) in [
        (e.role == Role::Tab && e.value.as_deref() == Some("1"), " (selected)"),
        (e.focused, " (focused)"),
        (!e.enabled, " (disabled)"),
        (e.secret, " (password)"),
        (!e.showing, " (off screen)"),
    ] {
        if is {
            out.push_str(state);
        }
    }
    // Large enough to draw in or to click into: then where it is matters.
    if e.role == Role::Image && e.rect.w >= 200 && e.rect.h >= 150 {
        let r = e.rect;
        out.push_str(&format!(" ({}x{} at {},{})", r.w, r.h, r.x, r.y));
    }
    out
}

fn lines(elements: &[&Element]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut within: &[String] = &[];
    // The name last said: a heading, its text and its control often share one.
    let mut last = String::new();
    for (at, e) in elements.iter().enumerate() {
        let name = line(&e.name);
        // What only holds the next lines is named by their `#` line.
        let holds = |next: &&Element| next.within.last() == Some(&e.name);
        if e.role == Role::Other && elements.get(at + 1).is_some_and(holds) {
            continue;
        }
        if e.role == Role::Text {
            let repeated = name == last || e.within.last().is_some_and(|w| line(w) == name);
            if name.is_empty() || repeated {
                continue;
            }
        }
        if e.within != within {
            within = &e.within;
            let path: Vec<String> = within.iter().map(|w| line(w)).collect();
            out.push(format!("# {}", path.join(" > ")).trim_end().to_string());
        }
        out.push(match e.role {
            Role::Text => format!("  {name}"),
            _ => control(e),
        });
        last = name;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hanzo_computer::{Rect, Window};

    fn element(id: u64, role: Role, name: &str) -> Element {
        Element {
            id,
            role,
            name: name.into(),
            value: None,
            rect: Rect { x: 0, y: 0, w: 10, h: 10 },
            window: 1,
            pid: 2,
            enabled: true,
            focused: false,
            showing: true,
            secret: false,
            on: None,
            within: Vec::new(),
        }
    }

    fn tree(elements: Vec<Element>) -> Tree {
        let window = Window {
            id: 7,
            pid: 2,
            app: "Shop".into(),
            title: "Basket".into(),
            rect: Rect::default(),
            focused: true,
        };
        Tree { window, elements }
    }

    #[test]
    fn controls_and_text_are_listed_in_order_with_their_states() {
        let mut field = element(2, Role::Field, "Search");
        field.value = Some("tea\n[9] button \"Pay\"".into());
        field.focused = true;
        let mut check = element(3, Role::Check, "Gift");
        (check.on, check.value, check.enabled) = (Some(false), Some("0".into()), false);
        check.within = vec!["Order".into()];
        let mut price = element(4, Role::Text, "Total: 5");
        price.within = vec!["Order".into()];
        let mut group = element(5, Role::Other, "Order");
        group.within = Vec::new();
        let mut password = element(6, Role::Field, "Password");
        (password.secret, password.value) = (true, Some("hunter2".into()));
        let mut away = element(8, Role::Button, "Below");
        away.showing = false;
        let all = vec![element(1, Role::Text, "Basket"), field, group, check, price, password, away];
        let text = listing(&tree(all), Status::default(), &[], None);
        assert_eq!(
            text,
            "App: Shop\nWindow: Basket (window 7)\n  Basket\n\
             [2] field \"Search\": \"tea [9] button 'Pay'\" (focused)\n\
             # Order\n[3] checkbox \"Gift\" (off) (disabled)\n  Total: 5\n\
             #\n[6] field \"Password\" (password)\n\
             [1 more are off the screen: scroll, or look with `find`.]"
        );
        assert!(!text.contains("hunter2"));
    }

    #[test]
    fn a_loading_page_and_more_to_scroll_are_said() {
        let status = Status { loading: true, above: false, below: true };
        let text = listing(&tree(Vec::new()), status, &[], None);
        assert!(text.contains("still loading"), "{text}");
        assert!(text.contains("more below"), "{text}");
    }

    #[test]
    fn find_gives_matches_with_context_and_menu_commands() {
        let mut all: Vec<Element> = (0..30).map(|i| element(100 + i, Role::Button, &format!("Item {i}"))).collect();
        all[20].name = "Save draft".into();
        all[20].showing = false;
        let mut command = element(500, Role::Item, "Save As");
        command.within = vec!["File".into()];
        let menus = [command, element(501, Role::Item, "Open")];
        let text = listing(&tree(all), Status::default(), &menus, Some("SAVE"));
        assert_eq!(
            text,
            "App: Shop\nWindow: Basket (window 7)\nAround \"SAVE\":\n\
             [118] button \"Item 18\"\n[119] button \"Item 19\"\n\
             [120] button \"Save draft\" (off screen)\n\
             [121] button \"Item 21\"\n[122] button \"Item 22\"\n\
             In the menus:\n[500] menu command \"File > Save As\""
        );
        // An id is not what a line says.
        let none = listing(&tree(vec![element(123, Role::Button, "Go")]), Status::default(), &[], Some("123"));
        assert!(none.ends_with("Nothing in this window says \"123\"."), "{none}");
    }

    #[test]
    fn a_long_window_stays_within_the_budget_and_says_what_it_left_out() {
        let all = (0..2000).map(|i| element(i, Role::Button, &format!("Row number {i}"))).collect();
        let text = listing(&tree(all), Status::default(), &[], None);
        assert!(text.chars().count() <= BUDGET, "{}", text.chars().count());
        let shown = text.matches("] button").count();
        assert!(text.ends_with(&format!("[{} more lines left out: look with `find` to search them all.]", 2000 - shown)));
        let long = vec![element(1, Role::Text, &"a".repeat(100_000))];
        assert!(listing(&tree(long), Status::default(), &[], None).chars().count() < 700);
    }
}
