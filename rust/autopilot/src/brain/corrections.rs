//! What a speaker takes back, and the words on the screen that may be clicked
//! when no control has the name.

use super::desk::{buttons, control, idle, Desk};
use super::*;
use crate::Rect;

#[test]
fn only_what_the_speaker_settled_on_is_left() {
    let mut wrong = Vec::new();
    for (spoken, wanted) in [
        ("Open Safari, actually open Notes.", "open Notes."),
        ("open safari no open calculator", "open calculator"),
        ("click save no wait click share", "click share"),
        ("Click Share, actually click New Note", "click New Note"),
        ("Click Share, no wait, New Note", "Click New Note"),
        ("Click New Note, sorry, Share", "Click Share"),
        ("Switch to Mail, no, Notes", "Switch to Notes"),
        ("Scroll down, actually scroll up", "scroll up"),
        ("Turn Wi-Fi on, no, off", "Turn Wi-Fi off"),
        ("Open Mail, no, make that Notes", "Open Notes"),
        ("Open Mail, no, Notes, actually Calendar", "Open Calendar"),
        (
            "Open Mail and click Reply, no, Forward",
            "Open Mail and click Forward",
        ),
        ("Open Mail, I meant Notes instead", "Open Notes"),
        ("Actually, open Notes", "open Notes"),
        ("Open Safari, actually never mind", "never mind"),
    ] {
        let got = lang::corrected(spoken);
        if lang::plain(&got) != lang::plain(wanted) {
            wrong.push(format!("{spoken:?}: wanted {wanted:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn ordinary_words_that_look_like_a_correction_stay() {
    let mut wrong = Vec::new();
    for spoken in [
        "Click No",
        "Click No, thanks",
        "Type hello, actually type goodbye",
        "Reply saying sorry, I can't make it",
        "Tell Sam no, wait for me",
        "Write I mean it",
        "Show windows with no tabs",
        "What does it actually cost?",
        "Search for no country for old men",
        "Create a note called wait, no",
        "Open the page that says no results",
        "Open Safari",
        "no",
        "No.",
        "Wait",
        "",
    ] {
        let got = lang::corrected(spoken);
        if got != spoken {
            wrong.push(format!("{spoken:?} became {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn what_follows_an_opening_no_is_the_request() {
    let mut desk = Desk::new("studio", buttons(&["Print", "No", "No thanks"]));
    desk.check(&[
        ("No, click Print instead", "press Print"),
        ("no click print", "press Print"),
        ("No wait, open Notes", "open notes"),
        ("Actually open Notes", "open notes"),
        ("Open Notes", "open notes"),
    ]);
}

#[test]
fn a_sentence_that_breaks_off_at_the_correction_is_not_acted_on() {
    let mut desk = Desk::new("studio", Vec::new());
    desk.check(&[("Open Safari, actually", "-"), ("Open Safari no wait", "-")]);
}

/// A word read at this height, and the line that clicking it gives.
fn word(text: &str, y: i32) -> (Word, String) {
    let rect = Rect {
        x: 100,
        y,
        w: 100,
        h: 20,
    };
    let (x, y) = rect.center();
    (
        Word {
            text: text.into(),
            rect,
        },
        format!("click {x},{y}"),
    )
}

/// A desk with these lines on the screen and no controls.
fn lines(lines: &[&(Word, String)]) -> Desk {
    let mut desk = Desk::new("studio", Vec::new());
    desk.look.words = lines.iter().map(|(w, _)| w.clone()).collect();
    desk
}

#[test]
fn only_one_line_saying_exactly_the_name_is_clicked() {
    let export = word("Export", 100);
    let longer = word("Export as PDF", 300);
    let first = word("Cancel", 500);
    let second = word("Cancel", 700);
    lines(&[&export, &longer, &first, &second]).check(&[
        ("click export", &export.1),
        ("click PDF", "-"),
        ("click cancel", "-"),
    ]);
}

#[test]
fn the_screen_is_read_for_clicks_and_nothing_else() {
    let mut desk = Desk::new("studio", Vec::new());
    for (request, looks) in [
        ("click Reject all", true),
        ("kliknij Odrzuć", true),
        ("reject all", true),
        ("translate this page", false),
        ("clickbait articles", false),
    ] {
        desk.look.reads = 0;
        desk.fresh();
        desk.say(request);
        assert_eq!(desk.look.reads > 0, looks, "{request}");
    }
}

#[test]
fn a_click_said_in_any_language_names_its_control() {
    let mut wrong = Vec::new();
    for (request, name) in [
        ("Click on the Save button", "Save"),
        ("tap Reject all.", "Reject all"),
        ("kliknij przycisk Zapisz", "Zapisz"),
        ("Kliknij w Ustawienia", "Ustawienia"),
        ("haz clic en el botón Guardar", "Guardar"),
        ("pincha en Ajustes", "Ajustes"),
        ("clique sur Enregistrer", "Enregistrer"),
        ("cliquez sur le bouton Annuler", "Annuler"),
        ("저장 버튼을 눌러줘", "저장"),
        ("설정 클릭해 주세요", "설정"),
        ("请点击保存按钮", "保存"),
        ("點一下設定", "設定"),
    ] {
        let got = Desk::new("studio", buttons(&[name])).say(request);
        if got != format!("press {name}") {
            wrong.push(format!("{request:?}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn other_requests_ask_for_no_click() {
    let mut wrong = Vec::new();
    for request in [
        "open Safari",
        "click",
        "kliknij",
        "abre Notas",
        "눌러줘",
        "打开备忘录",
        "what does click mean",
    ] {
        if lang::read(request).is_some_and(|r| r.kind == "press") {
            wrong.push(request);
        }
    }
    assert!(wrong.is_empty(), "read as a click: {wrong:?}");
}

#[test]
fn a_character_read_from_an_icon_does_not_hide_a_line() {
    let send = word("发消息", 100);
    let bench = word("品工作台", 300);
    let drive = word("P 微盘", 500);
    lines(&[&send, &bench, &drive]).check(&[
        ("点击工作台", &bench.1),
        ("点击微盘", &drive.1),
        ("点击消息", "-"),
        ("点击工作", "-"),
    ]);
}

#[test]
fn a_first_character_that_changes_the_meaning_is_no_icon() {
    for (request, shown) in [
        ("点击保存更改", "不保存更改"),
        ("点击发送邮件", "已发送邮件"),
        ("点击保存更改", "不 保存更改"),
        ("click messages", "2 messages"),
    ] {
        let line = word(shown, 100);
        let got = lines(&[&line]).say(request);
        assert!(idle(&got), "{request} clicked {shown}: {got}");
    }
}

#[test]
fn an_unspaced_request_ranks_the_label_it_holds_first() {
    let elements = vec![
        control(1, Role::Button, "消息"),
        control(2, Role::Button, "品 工作台"),
    ];
    let (ranked, related) = find::rank("点击工作台", &elements, "");
    assert!(related);
    assert_eq!(ranked.first().map(|e| e.id), Some(2));
}
