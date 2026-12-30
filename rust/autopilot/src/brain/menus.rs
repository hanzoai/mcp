//! Commands in a window's menus, closed ones included, and words for moving the
//! window.

use super::desk::*;
use super::*;

/// The commands of the menus, numbered from 101.
fn menu(names: &[&str]) -> Vec<Element> {
    (101..)
        .zip(names)
        .map(|(id, name)| control(id, Role::Item, name))
        .collect()
}

fn desk(commands: &[&str]) -> Desk {
    let mut desk = Desk::new("Test", Vec::new());
    desk.look.menu = menu(commands);
    desk
}

const COMMANDS: &[&str] = &[
    "New",
    "Save",
    "Save As…",
    "Duplicate",
    "Print…",
    "Find…",
    "Delete",
    "Actual Size",
    "Bold",
    "Zoom",
    "PDF…",
];

#[test]
fn a_command_in_a_closed_menu_is_found_by_its_name() {
    desk(COMMANDS).check(&[
        ("Actual size.", "press Actual Size"),
        ("Please export as PDF", "press PDF…"),
        ("file export as pdf", "press PDF…"),
        ("Could you duplicate this file, please?", "press Duplicate"),
        ("Export this document as PDF.", "press PDF…"),
        ("print the page", "press Print…"),
        ("choose Save As", "press Save As…"),
        ("save", "press Save"),
        ("save as", "press Save As…"),
        ("view zoom", "press Zoom"),
    ]);
}

#[test]
fn anything_looser_than_a_commands_name_presses_no_menu_command() {
    let mut desk = desk(COMMANDS);
    let mut wrong = Vec::new();
    for request in [
        "zoom",
        "merge all windows",
        "export",
        "delete the file",
        "open the file",
        "make the text bold",
        "save the date",
        "what is the actual size?",
        "type duplicate",
        "duplicate the budget file",
    ] {
        desk.fresh();
        let got = desk.say(request);
        if COMMANDS.iter().any(|n| got == format!("press {n}")) {
            wrong.push(format!("{request:?}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn what_is_on_screen_under_that_name_comes_before_the_menu() {
    let mut desk = Desk::new("Test", buttons(&["Duplicate"]));
    desk.look.menu = menu(COMMANDS);
    assert_eq!(desk.say("duplicate"), "press Duplicate");
}

#[test]
fn menus_are_not_read_for_a_request_that_cannot_be_a_name() {
    let mut desk = desk(COMMANDS);
    desk.say("write a note to Dana about the lunch we had on Friday");
    assert_eq!(desk.look.menus, 0);
}

#[test]
fn a_later_part_of_a_request_can_be_a_menu_command() {
    let mut desk = Desk::new("Test", buttons(&["Budget"]));
    desk.look.menu = menu(COMMANDS);
    assert_eq!(
        desk.say("open the budget and then export as pdf"),
        "press Budget / press PDF…"
    );
}

#[test]
fn a_command_of_more_words_is_not_the_button_named_by_its_first() {
    let mut desk = Desk::new("Test", buttons(&["Save"]));
    desk.say("press save");
    assert_eq!(desk.say("save as"), here("@saveas"));
}

#[test]
fn a_button_is_pressed_and_not_the_label_drawn_on_it() {
    let button = control(1, Role::Button, "Yes");
    let mut label = control(2, Role::Text, "Yes");
    label.rect = Rect {
        x: button.rect.x + 30,
        y: button.rect.y + 4,
        w: 24,
        h: 14,
    };
    let mut desk = Desk::new("Test", vec![button, label]);
    let (out, _, _) = desk.brain.decide("press yes", &desk.screen, &mut desk.look);
    let rules::Out::Act { plan, .. } = out else {
        panic!("nothing pressed");
    };
    assert_eq!(plan.acts, [Act::Press { element: 1 }]);
}

const WINDOW: &[&str] = &[
    "Fill",
    "Center",
    "Left",
    "Right",
    "Top Right",
    "Bottom Left",
    "Return to Previous Size",
];

/// What moving the window comes to: the system's keys where it has them, else
/// the command of the Window menu.
fn moved(shortcut: &str, command: &str) -> String {
    if cfg!(target_os = "macos") || shortcut.is_empty() {
        format!("press {command}")
    } else {
        here(&format!("@{shortcut}"))
    }
}

#[test]
fn everyday_words_move_the_window() {
    let mut desk = desk(WINDOW);
    let mut wrong = Vec::new();
    for (request, shortcut, command) in [
        (
            "Put this window on the left half of the screen, please.",
            "lefthalf",
            "Left",
        ),
        ("move the window to the right", "righthalf", "Right"),
        (
            "move the window to the top right corner of the screen",
            "",
            "Top Right",
        ),
        ("snap to the bottom left", "", "Bottom Left"),
        ("tile the window left", "lefthalf", "Left"),
        ("maximize this window", "maximize", "Fill"),
        ("fill the screen with this window", "maximize", "Fill"),
        ("center the window", "", "Center"),
        ("put the window in the middle of the screen", "", "Center"),
        (
            "put the window back how it was",
            "restore",
            "Return to Previous Size",
        ),
        ("restore the window", "restore", "Return to Previous Size"),
    ] {
        desk.fresh();
        let (got, expected) = (desk.say(request), moved(shortcut, command));
        if got != expected {
            wrong.push(format!("{request:?}: wanted {expected:?}, got {got:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn what_is_not_about_the_front_window_does_not_move_it() {
    let mut desk = desk(WINDOW);
    let moves: Vec<String> = ["lefthalf", "righthalf", "maximize", "restore"]
        .iter()
        .map(|s| here(&format!("@{s}")))
        .filter(|k| k != "say")
        .chain(WINDOW.iter().map(|c| format!("press {c}")))
        .collect();
    let mut wrong = Vec::new();
    for request in [
        "move this to the left",
        "put the picture on the left of the screen",
        "move the window to the other screen",
        "center the text",
        "center this",
        "fill the form",
        "restore the file",
        "put the window title on the left",
        "don't move the window to the left",
        "move the left window",
        "snap a photo of the screen",
        "move this window to the right display",
        "put the window on the left screen",
        "move the window to the screen on the right",
        "put this window on the left half of the right screen",
        "snap this to the left",
        "move it to the top of the screen",
        "tile that right",
        "fill the screen with this",
        "center it in the window",
        "put this at the top of the window",
        "snap to the left of the window",
    ] {
        desk.fresh();
        let got = desk.say(request);
        if got.split(" / ").any(|part| moves.iter().any(|m| m == part)) {
            wrong.push(format!("{request:?}: moved the window, {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_move_is_one_step_of_a_longer_request_and_can_be_asked_twice() {
    let fill = moved("maximize", "Fill");
    let left = moved("lefthalf", "Left");
    let mut desk = desk(WINDOW);
    desk.screen.elements = buttons(&["Budget"]);
    assert_eq!(
        desk.say("open the budget and put the window on the left"),
        format!("press Budget / {left}")
    );
    desk.fresh();
    assert_eq!(
        desk.say(
            "open Safari and maximize the window and then open Calculator and maximize the window"
        ),
        format!("open safari / {fill} / open calculator / {fill}")
    );
}

#[test]
fn a_click_for_an_earlier_part_is_not_the_move() {
    let left = moved("lefthalf", "Left");
    let mut desk = Desk::new("Test", buttons(&["Left column", "Back"]));
    desk.look.menu = menu(WINDOW);
    assert_eq!(
        desk.say("select the left column and then move the window to the left"),
        format!("press Left column / {left}")
    );
    desk.fresh();
    assert_eq!(
        desk.say("go back and then put the window back"),
        format!(
            "press Back / {}",
            moved("restore", "Return to Previous Size")
        )
    );
}

#[test]
fn the_applications_own_control_for_the_move_comes_first() {
    for request in ["maximize the window", "maximize this window"] {
        let mut desk = Desk::new("Test", buttons(&["Maximize Window"]));
        desk.look.menu = menu(WINDOW);
        assert_eq!(desk.say(request), "press Maximize Window", "{request}");
    }
}
