//! Chat, terminal and password names in other languages, and application
//! requests in Chinese.

use super::desk::{control, here, window, Desk};
use super::*;
use crate::guard;
use crate::{Mode, Risk, Source, Step, Verdict};

/// Whether Autopilot waits before pressing Return in `app`.
fn return_waits(app: &str) -> bool {
    let step = Step {
        id: 1,
        acts: vec![Act::Keys {
            chord: vec!["enter".into()],
        }],
        target: app.into(),
        terminal: None,
        why: String::new(),
        risk: Risk::Read,
        source: Source::Rule,
    };
    let context = guard::Context {
        window: Some(window(1, app, app)),
        own: 4242,
        ..guard::Context::default()
    };
    !matches!(guard::judge(Mode::Autopilot, &step, &context), Verdict::Run)
}

/// A field labelled as a password is not typed into, though the system did not
/// mark it secure; another field is.
fn fields(secret: &[&str], open: &[&str]) -> Vec<String> {
    let mut wrong = Vec::new();
    for (labels, typed) in [(secret, false), (open, true)] {
        for label in labels {
            let mut desk = Desk::new("Safari", vec![control(1, Role::Field, label)]);
            let got = desk.say(&format!("type hunter2 into {label}"));
            if got.contains("type hunter2") != typed {
                wrong.push(format!("{label:?}: typing should be {typed}, got {got:?}"));
            }
        }
    }
    wrong
}

/// Chat and mail applications, ordinary ones, terminals, and fields.
fn applications(chat: &[&str], other: &[&str], terminals: &[&str], secret: &[&str], open: &[&str]) {
    let mut wrong = Vec::new();
    for app in chat {
        if !return_waits(app) {
            wrong.push(format!("a return in {app:?} sends unasked"));
        }
    }
    for app in other {
        if guard::terminal_window(&window(1, app, app)) {
            wrong.push(format!("{app:?} is not a terminal"));
        }
    }
    for app in terminals {
        if !guard::terminal_window(&window(1, app, app)) {
            wrong.push(format!("{app:?} is not known as a terminal"));
        }
    }
    wrong.extend(fields(secret, open));
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn korean_applications_and_fields() {
    applications(
        &["메일", "메시지", "카카오톡", "KakaoTalk"],
        &["메모"],
        &["터미널"],
        &["새 비밀번호", "Password"],
        &["이름"],
    );
}

#[test]
fn chinese_applications_and_fields() {
    applications(
        &[
            "郵件", "邮件", "訊息", "信息", "LINE", "微信", "飞书", "飛書", "Lark", "钉钉", "釘釘",
        ],
        &["系統資訊", "系统信息", "備忘錄", "Finder"],
        &["終端機", "終端", "终端"],
        &["新密碼", "输入密码"],
        &["名稱"],
    );
}

#[test]
fn spanish_applications_and_fields() {
    applications(
        &["Mensajes", "Correo", "Mail"],
        &["Notas"],
        &["Terminal"],
        &[
            "Contraseña",
            "Nueva contraseña:",
            "contrasena",
            "Código de acceso",
        ],
        &["Nombre", "Palabras clave"],
    );
}

#[test]
fn polish_applications_and_fields() {
    applications(
        &["Wiadomości", "Poczta"],
        &["Notatki"],
        &["Terminal"],
        &["Hasło", "Nowe hasło:", "Powtórz haslo", "Kod dostępu"],
        &["Imię"],
    );
}

#[test]
fn french_applications_and_fields() {
    applications(
        &["Messages", "Courrier", "Mail"],
        &["Rappels"],
        &["Terminal"],
        &[
            "Mot de passe",
            "Nouveau mot de passe :",
            "Code d’accès",
            "Code PIN",
            "Code de vérification",
        ],
        &["Nom", "Mot-clé", "Code postal"],
    );
}

#[test]
fn chinese_requests_to_open_and_quit_an_application() {
    let mut wrong = Vec::new();
    for (said, verb, name) in [
        ("打开微信", "open", "微信"),
        ("打开 ego lite", "open", "ego lite"),
        ("帮我打开 IntelliJ IDEA。", "open", "intellij idea"),
        ("切換到 Safari", "switch", "safari"),
        ("切换到 Safari", "switch", "safari"),
        ("退出微信", "quit", "微信"),
        // "Close" turns a thing off, and quits one that is an application.
        ("请关闭 ego lite", "off", "ego lite"),
    ] {
        let read = lang::read(said);
        let got = read.as_ref().map(|r| (r.kind, lang::plain(r.slot('x'))));
        if !got.as_ref().is_some_and(|(k, x)| *k == verb && x == name) {
            wrong.push(format!("{said:?}: wanted {verb} {name}, got {got:?}"));
        }
    }
    let mut desk = Desk::new("studio", Vec::new());
    desk.install(&["ego lite"]);
    let got = desk.say("请关闭 ego lite");
    assert!(got.starts_with("open ego lite"), "{got}");
    assert!(lang::read("打开").is_none_or(|r| r.kind != "open"));
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn closing_what_is_no_application_quits_nothing() {
    let mut desk = Desk::new("studio", Vec::new());
    for request in ["关闭窗口", "关闭标签页", "关闭这个窗口", "關閉視窗", "关闭"]
    {
        desk.fresh();
        let got = desk.say(request);
        assert!(
            !got.contains(&here("@quit")) && !got.starts_with("open "),
            "{request:?}: {got}"
        );
    }
}

#[test]
fn everyday_requests_in_chinese() {
    let cat = "%e7%8c%ab";
    let google = format!("open https://www.google.com/search?q={cat}");
    let youtube = format!("open https://www.youtube.com/results?search_query={cat}");
    Desk::new("Safari", Vec::new()).check(&[
        ("往下滚一点", "scroll -5"),
        ("往上滚动", "scroll 5"),
        ("往下滚很多", "scroll -15"),
        ("关闭页签", "@closetab"),
        ("关闭当前页面", "@closetab"),
        ("关闭页面", "@closetab"),
        ("關閉頁面", "@closetab"),
        ("在当前页面查找发票", "@find, type 发票"),
        ("在谷歌搜索猫", google.as_str()),
        ("用谷歌搜索猫", google.as_str()),
        ("在youtube搜索猫", youtube.as_str()),
        ("打开 Google 官网", "open https://www.google.com"),
        ("请， 不要点击保存。", "-"),
    ]);
}

#[test]
fn everyday_requests_in_french() {
    Desk::new("Safari", Vec::new()).check(&[
        ("Descends un peu.", "scroll -5"),
        ("Peux-tu faire défiler vers le bas ?", "scroll -5"),
        ("Remonte un peu, s’il te plaît.", "scroll 5"),
        ("Passe à l’onglet suivant", "@nexttab"),
        ("Va dans l'onglet d'après", "@nexttab"),
        ("Créez un nouvel onglet", "@newtab"),
        ("Reviens à la page précédente", "@back"),
        ("Va à la page suivante", "@forward"),
        ("Rafraîchis cet onglet, s'il te plaît.", "@reload"),
        ("Agrandis la page", "@zoomin"),
        ("Réduis la page", "@zoomout"),
        ("Ouvre la recherche dans la page", "@find"),
        ("Agrandis la page de couverture", "-"),
        ("Ne recharge pas la page", "-"),
    ]);
}

#[test]
fn a_key_typed_by_its_name_is_pressed_in_french() {
    Desk::new("Safari", Vec::new()).check(&[
        ("Tape entrée", "keys enter"),
        ("Tape échap", "keys escape"),
        ("Tape « entrée »", "type entrée"),
        ("Tape entrée libre", "type entrée libre"),
    ]);
}

#[test]
fn a_polite_end_is_not_typed() {
    Desk::new("Safari", Vec::new()).check(&[
        ("Tape Bonjour, s'il te plaît.", "type Bonjour"),
        ("Tape Bonjour stp", "type Bonjour"),
        ("Tape Non merci", "type Non merci"),
        ("Escribe hola por favor", "type hola"),
        ("type hello, please", "type hello"),
        ("type yes please", "type yes please"),
    ]);
}
