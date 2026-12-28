//! Which of several controls of one name a request means: the row or card it
//! names.

use super::desk::*;
use super::*;

fn boxed(id: u64, role: Role, name: &str, x: i32, y: i32, w: i32, h: i32) -> Element {
    Element {
        rect: Rect { x, y, w, h },
        ..control(id, role, name)
    }
}

/// The control pressed for `part`, if one is.
fn chosen(elements: &[Element], part: &str) -> Option<u64> {
    let mut desk = Desk::new("Safari", elements.to_vec());
    let (out, _, _) = desk.brain.decide(part, &desk.screen, &mut desk.look);
    match out {
        rules::Out::Act { plan, .. } => match plan.acts.as_slice() {
            [Act::Press { element }] => Some(*element),
            _ => None,
        },
        _ => None,
    }
}

/// Three products in rows: names are 1, 3, 5 and their buttons 2, 4, 6.
fn shop() -> Vec<Element> {
    (0..)
        .zip(["Red shoes", "Blue sandals", "Green boots"])
        .flat_map(|(row, name)| {
            let y = 160 + row * 32;
            let id = row as u64 * 2;
            [
                boxed(id + 1, Role::Link, name, 60, y, 500, 26),
                boxed(id + 2, Role::Button, "Add to Cart", 620, y, 100, 26),
            ]
        })
        .collect()
}

#[test]
fn the_row_the_request_names_decides_between_controls_of_one_name() {
    assert_eq!(chosen(&shop(), "Add the blue sandals to the cart"), Some(4));
}

#[test]
fn in_a_list_of_cards_the_button_below_the_name_is_meant() {
    let page: Vec<Element> = (0..)
        .zip([
            ("Over-Ear Headphones, Black", 318, 474),
            ("Over-Ear Headphones - White", 576, 709),
            ("Travel Headphones, Blue", 804, 960),
        ])
        .flat_map(|(card, (name, title, button))| {
            let id = card as u64 * 2;
            [
                boxed(id + 1, Role::Link, name, 834, title - 12, 466, 24),
                boxed(id + 2, Role::Link, "Add to cart", 834, button - 16, 266, 32),
            ]
        })
        .collect();
    assert_eq!(
        chosen(&page, "Add the white headphones to the cart"),
        Some(4)
    );
    assert_eq!(
        chosen(&page, "Add the black headphones to the cart"),
        Some(2)
    );
    assert_eq!(
        chosen(&page, "Add the blue headphones to the cart"),
        Some(6)
    );
    assert_eq!(chosen(&page, "Add the headphones to the cart"), None);
}

#[test]
fn in_a_grid_of_cards_the_button_in_the_names_column_is_meant() {
    let mut page = Vec::new();
    for row in 0..3 {
        for (column, color) in (0..).zip(["Red", "Blue", "Green"]) {
            let id = (row * 3 + column) as u64 * 2;
            let x = 100 + column * 213;
            page.push(boxed(
                id + 1,
                Role::Link,
                &format!("{color} mug {row}"),
                x,
                100 + row * 520,
                195,
                50,
            ));
            page.push(boxed(
                id + 2,
                Role::Button,
                "Add to cart",
                x,
                320 + row * 520,
                195,
                24,
            ));
        }
    }
    let mut wrong = Vec::new();
    for row in 0..3u64 {
        for (column, color) in (0..).zip(["Red", "Blue", "Green"]) {
            let want = (row * 3 + column) * 2 + 2;
            let got = chosen(&page, &format!("Add the {color} mug {row} to the cart"));
            if got != Some(want) {
                wrong.push(format!("{color} {row}: wanted {want}, got {got:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    assert_eq!(chosen(&page, "Add the blue mug to the cart"), None);
}

#[test]
fn a_caption_right_under_its_button_keeps_that_button() {
    let page: Vec<Element> = (0..)
        .zip(["Red", "Blue", "Green"])
        .flat_map(|(row, name)| {
            let y = 100 + row * 200;
            let id = row as u64 * 2;
            [
                boxed(id + 1, Role::Button, "Add to Cart", 60, y, 100, 26),
                boxed(id + 2, Role::Text, name, 60, y + 26, 100, 26),
            ]
        })
        .collect();
    assert_eq!(chosen(&page, "Add the blue one to the cart"), Some(3));
}

#[test]
fn without_a_row_to_go_by_nothing_is_pressed() {
    assert_eq!(chosen(&shop(), "Click Add to Cart"), None);
    assert_eq!(chosen(&shop(), "Add the yellow hat to the cart"), None);
    let mut two = shop();
    two.push(boxed(7, Role::Link, "Blue sandals, wide", 60, 256, 500, 26));
    two.push(boxed(8, Role::Button, "Add to Cart", 620, 256, 100, 26));
    assert_eq!(chosen(&two, "Add the blue sandals to the cart"), None);
}

#[test]
fn a_command_beats_a_place_of_that_name() {
    assert_eq!(chosen(&buttons(&["Save"]), "Click Save"), Some(1));
    let both = [
        boxed(1, Role::Item, "Archive", 0, 100, 100, 26),
        boxed(2, Role::Button, "Archive", 0, 60, 100, 26),
    ];
    assert_eq!(chosen(&both, "Archive the invoice"), Some(2));
    assert_eq!(chosen(&both, "Open the archive"), Some(1));
}
