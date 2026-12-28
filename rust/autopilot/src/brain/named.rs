//! Opening and quitting applications where the verb comes last, and the names
//! applications have in other languages.

use super::desk::{buttons, control, here, idle, Desk};
use super::*;
use serde_json::json;

fn installed(names: &[&str]) -> Desk {
    Desk::new("studio", Vec::new()).only(names)
}

const MANY: &[&str] = &[
    "Aside",
    "ara browser",
    "Slack",
    "Tailscale",
    "Claude",
    "News",
    "Safari",
    "KakaoTalk",
    "T3 Code (Beta)",
    "Parallels Desktop",
    "FL Studio",
    "FL Cloud Plugins",
    "BIG-IP Edge Client",
];

/// Each name said means this one application, or, with `""`, none.
fn means(apps: &[&str], language: &str, rows: &[(&str, &str)]) {
    let desk = installed(apps);
    let mut wrong = Vec::new();
    for (said, app) in rows {
        let found = desk.found(said, language);
        let right = match *app {
            "" => found.is_empty(),
            app => found == [app],
        };
        if !right {
            wrong.push(format!("{said:?}: wanted {app:?}, found {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_verb_at_the_end_takes_the_name_before_it() {
    let rows = [
        ("슬랙 열어줘", "open", "슬랙"),
        ("aside 브라우저 좀 열어줄래?", "open", "aside 브라우저"),
        ("사파리열어줘", "open", "사파리"),
        ("메모 실행해 주세요.", "open", "메모"),
        ("Slack 종료해줘", "quit", "slack"),
        ("계산기 켜줘", "open", "계산기"),
        ("음악 꺼 줘", "off", "음악"),
        // The same words in separate letters, as some keyboards send them.
        (
            "\u{1106}\u{1166}\u{1106}\u{1169} \u{110b}\u{1167}\u{11af}\u{110b}\u{1165}\u{110c}\u{116f}",
            "open",
            "메모",
        ),
    ];
    let mut wrong = Vec::new();
    for (said, verb, name) in rows {
        let read = lang::read(said);
        let got = read.as_ref().map(|r| (r.kind, lang::plain(r.slot('x'))));
        let right = got
            .as_ref()
            .is_some_and(|(k, x)| *k == verb && *x == lang::plain(name));
        if !right {
            wrong.push(format!("{said:?}: wanted {verb} {name}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn other_requests_open_and_quit_nothing() {
    let mut desk = installed(&["Safari", "Notes"]);
    for request in [
        "열어줘",
        "종료해줘",
        "사파리 열지 마",
        "“메모 열어줘”라고 입력해줘",
        "이거 눌러줘",
        "사파리에서 뉴스 검색해줘",
    ] {
        desk.fresh();
        let got = desk.say(request);
        // "Quit" alone quits what is in front.
        let quits = request != "종료해줘" && got.contains(&here("@quit"));
        assert!(
            !quits && !got.contains("open notes") && !got.starts_with("open http"),
            "{request:?}: {got}"
        );
        if request != "사파리에서 뉴스 검색해줘" {
            assert!(!got.contains("open safari"), "{request:?}: {got}");
        }
    }
}

#[test]
fn a_particle_or_a_kind_word_does_not_hide_a_name() {
    means(
        MANY,
        "ko",
        &[
            ("aside browser", "Aside"),
            ("aside 브라우저", "Aside"),
            ("Slack 앱을", "Slack"),
            ("슬랙으로", "Slack"),
            ("카톡", "KakaoTalk"),
            ("ara browser", "ara browser"),
            ("browser", "Safari"),
            ("브라우저", "Safari"),
        ],
    );
}

#[test]
fn a_browser_said_as_such_is_the_browser_installed() {
    let mut desk = installed(&["Safari"]);
    desk.check(&[
        ("open browser", "open safari"),
        ("open my browser", "open safari"),
        ("open my default browser", "open safari"),
        ("open the web browser", "open safari"),
        ("브라우저 열어줘", "open safari"),
        ("ouvre le navigateur", "open safari"),
        ("abre el navegador", "open safari"),
        ("otwórz przeglądarkę", "open safari"),
    ]);
}

#[test]
fn a_word_before_browser_that_is_no_application_names_none() {
    means(
        MANY,
        "ko",
        &[
            ("new browser", ""),
            ("other browser", ""),
            ("새 브라우저", ""),
        ],
    );
}

#[test]
fn a_name_written_as_it_sounds() {
    means(
        MANY,
        "ko",
        &[
            ("어사이드", "Aside"),
            ("어사이드 브라우저", "Aside"),
            ("테일스케일을", "Tailscale"),
            ("클로드", "Claude"),
        ],
    );
}

#[test]
fn a_name_of_several_words_short_ones_too() {
    means(
        MANY,
        "ko",
        &[
            ("t3 code", "T3 Code (Beta)"),
            ("T3Code", "T3 Code (Beta)"),
            ("t3", "T3 Code (Beta)"),
            ("t3 code 앱을", "T3 Code (Beta)"),
            ("fl studio", "FL Studio"),
            ("fl cloud", "FL Cloud Plugins"),
            ("big ip", "BIG-IP Edge Client"),
        ],
    );
}

#[test]
fn each_word_in_the_letters_it_is_said_in() {
    means(
        MANY,
        "ko",
        &[
            ("T3 코드", "T3 Code (Beta)"),
            ("티쓰리 코드", "T3 Code (Beta)"),
            ("티3 코드", "T3 Code (Beta)"),
            ("에프엘 스튜디오", "FL Studio"),
            ("패러렐즈", "Parallels Desktop"),
            ("패러렐즈 데스크탑", "Parallels Desktop"),
            ("아라 브라우저", "ara browser"),
        ],
    );
}

#[test]
fn part_of_a_name_that_says_too_little_is_no_name() {
    means(
        MANY,
        "ko",
        &[
            ("fl", ""),
            ("t3 channel", ""),
            ("새 탭", ""),
            ("새 창", ""),
            ("코드 리뷰", ""),
            ("code review", ""),
        ],
    );
}

#[test]
fn an_everyday_word_names_no_application() {
    let rows: Vec<(&str, &str)> = [
        "사이트",
        "링크",
        "파일",
        "폴더",
        "페이지",
        "다운로드 폴더",
        "첨부파일",
        "이슈 목록",
        "채널",
        "리스트",
        "사이드바",
        "aside 탭",
        "slack 채널",
        "블루투스",
    ]
    .iter()
    .map(|said| (*said, ""))
    .collect();
    means(MANY, "ko", &rows);
}

#[test]
fn a_systems_applications_are_named_in_korean() {
    installed(&[
        "Notes",
        "Calculator",
        "Activity Monitor",
        "System Settings",
        "iPhone Mirroring",
    ])
    .check(&[
        ("메모 열어줘", "open notes"),
        ("계산기 켜줘", "open calculator"),
        ("활성 상태 보기 열어줘", "open activity monitor"),
        ("설정 열어줘", "open system settings"),
        ("아이폰 미러링 열어줘", "open iphone mirroring"),
    ]);
}

#[test]
fn quitting_said_in_korean() {
    let apps = ["Notes", "Calculator", "Bluetooth Setup"];
    installed(&apps).check(&[("메모 종료해줘", &here("open notes; then @quit"))]);
    Desk::new("Notes", Vec::new())
        .only(&apps)
        .check(&[("메모 앱 꺼줘", "@quit")]);
    let mut front = Desk::new("Notes", Vec::new()).only(&apps);
    for request in [
        "블루투스 켜줘",
        "창 닫아줘",
        "팝업 닫아줘",
        "컴퓨터 꺼줘",
        "시스템 종료해줘",
        "블루투스 꺼줘",
    ] {
        front.fresh();
        let got = front.say(request);
        assert!(
            !got.contains(&here("@quit")) && !got.starts_with("open "),
            "{request:?}: {got}"
        );
    }
}

#[test]
fn a_switch_with_the_name_of_an_application_is_the_switch() {
    let mut calendar = control(1, Role::Check, "캘린더");
    calendar.value = Some("on".into());
    Desk::new("studio", vec![calendar])
        .only(&["Calendar"])
        .check(&[("캘린더 꺼줘", "press 캘린더")]);
    installed(&["Calendar"]).check(&[("캘린더 꺼줘", &here("open calendar; then @quit"))]);
}

#[test]
fn a_translated_name_in_a_desktop_entry_is_found() {
    let mut desk = installed(&[]);
    desk.entry(
        "fake",
        "Name=Fake\nName[ko]=가짜\nName[es]=Imitación\nExec=fake",
    );
    assert_eq!(desk.found("가짜", "ko"), ["Fake"]);
    assert_eq!(desk.found("imitación", "es"), ["Fake"]);
}

#[test]
fn a_translated_name_inside_a_bundle_is_found() {
    let dir = tempfile::tempdir().expect("dir");
    for (lproj, said) in [("ko", "가짜"), ("es", "Imitación")] {
        let resources = dir
            .path()
            .join(format!("Fake.app/Contents/Resources/{lproj}.lproj"));
        std::fs::create_dir_all(&resources).expect("bundle");
        std::fs::write(
            resources.join("InfoPlist.strings"),
            format!("\"CFBundleDisplayName\" = \"{said}\";\n"),
        )
        .expect("write");
    }
    let mut index = apps::Apps::new(vec![dir.path().to_path_buf()]);
    for (said, language) in [("가짜", 3), ("imitación", 5)] {
        let found: Vec<String> = index
            .find(&find::name(said, language))
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(found, ["Fake"], "{said}");
    }
}

#[test]
fn an_applications_own_name_comes_before_a_translated_one() {
    let mut desk = installed(&[]);
    desk.entry("siri", "Name=Siri\nExec=siri");
    desk.entry("siri-ai", "Name=Siri AI\nName[ko]=Siri\nExec=siri-ai");
    assert_eq!(desk.found("siri", "ko"), ["Siri"]);
}

#[test]
fn a_word_is_not_the_part_of_a_name_before_its_hyphen() {
    means(
        &["Single Sign-On"],
        "en",
        &[("signal", ""), ("Signal app", ""), ("signum", "")],
    );
}

const SPANISH: &[&str] = &[
    "Weather",
    "System Settings",
    "Find My",
    "TextEdit",
    "Mail",
    "Safari",
    "Notes",
];

#[test]
fn spanish_names_people_say() {
    means(
        SPANISH,
        "es",
        &[
            ("clima", "Weather"),
            ("configuración del sistema", "System Settings"),
            ("configuracion del sistema", "System Settings"),
            ("ajustes", "System Settings"),
            ("preferencias del sistema", "System Settings"),
            ("encontrar", "Find My"),
            ("editor de texto", "TextEdit"),
            ("correo", "Mail"),
            ("navegador", "Safari"),
        ],
    );
}

#[test]
fn spanish_everyday_words_name_no_application() {
    means(
        SPANISH,
        "es",
        &[
            ("correos", ""),
            ("configurar", ""),
            ("el clima de hoy", ""),
            ("nota", ""),
        ],
    );
}

#[test]
fn a_systems_applications_are_named_in_spanish() {
    installed(&["Notes", "Calculator", "System Settings", "Reminders"]).check(&[
        ("open notas", "open notes"),
        ("open calculadora", "open calculator"),
        ("open ajustes del sistema", "open system settings"),
        ("open recordatorios", "open reminders"),
    ]);
}

#[test]
fn polish_names_in_the_form_they_take_after_a_verb() {
    means(
        &[
            "Weather",
            "System Settings",
            "Music",
            "Mail",
            "Safari",
            "Photos",
        ],
        "pl",
        &[
            ("pocztę", "Mail"),
            ("przeglądarkę", "Safari"),
            ("przegladarka", "Safari"),
            ("ustawienia", "System Settings"),
            ("muzykę", "Music"),
            ("pogodę", "Weather"),
            ("zdjecia", "Photos"),
        ],
    );
}

#[test]
fn a_systems_applications_are_named_in_polish() {
    installed(&[
        "Notes",
        "Calculator",
        "System Settings",
        "Reminders",
        "Safari",
        "Mail",
    ])
    .check(&[
        ("open notatki", "open notes"),
        ("open kalkulator", "open calculator"),
        ("open ustawienia systemowe", "open system settings"),
        ("open przypomnienia", "open reminders"),
        ("otwórz Safari", "open safari"),
        ("Otwórz notatki.", "open notes"),
        ("otwórz kalkulator", "open calculator"),
        ("przejdź do ustawień systemowych", "open system settings"),
        ("czy możesz otworzyć pocztę?", "open mail"),
    ]);
}

const FRENCH: &[&str] = &[
    "Weather",
    "System Settings",
    "Mail",
    "Safari",
    "Calendar",
    "Calculator",
];

#[test]
fn french_names_people_say() {
    means(
        FRENCH,
        "fr",
        &[
            ("réglages", "System Settings"),
            ("reglages", "System Settings"),
            ("préférences système", "System Settings"),
            ("paramètres", "System Settings"),
            ("navigateur", "Safari"),
            ("courrier", "Mail"),
            ("calculette", "Calculator"),
            ("meteo", "Weather"),
        ],
    );
}

#[test]
fn french_everyday_words_name_no_application() {
    means(
        FRENCH,
        "fr",
        &[
            ("régler", ""),
            ("naviguer", ""),
            ("la météo de demain", ""),
            ("courriers", ""),
            ("agenda", ""),
        ],
    );
}

#[test]
fn a_systems_applications_are_named_in_french() {
    installed(&["Calculator", "System Settings", "Reminders", "Calendar"]).check(&[
        ("open calculatrice", "open calculator"),
        ("open réglages système", "open system settings"),
        ("open rappels", "open reminders"),
        ("open calendrier", "open calendar"),
    ]);
}

/// A page with links by these names, and the applications of a Mac.
fn links(names: &[&str]) -> Desk {
    let links = (1..)
        .zip(names)
        .map(|(id, name)| control(id, Role::Link, name))
        .collect();
    Desk::new("Safari", links).only(&["Maps"])
}

#[test]
fn a_link_with_a_translated_applications_name_is_clicked() {
    links(&["Home", "Plans"]).check(&[
        ("open plans", "press Plans"),
        ("Open Plans.", "press Plans"),
        ("open the plans", "press Plans"),
        ("open the Plans link", "press Plans"),
    ]);
}

#[test]
fn with_no_link_to_click_the_translated_name_opens_the_application() {
    links(&[]).check(&[("open plans", "open maps")]);
    links(&["Pricing"]).check(&[("open plans", "open maps")]);
    let mut off = links(&["Plans"]);
    off.screen.elements[0].enabled = false;
    off.check(&[("open plans", "open maps")]);
}

#[test]
fn an_applications_own_name_means_the_application() {
    links(&["Maps"]).check(&[("open maps", "open maps")]);
}

#[test]
fn two_links_by_the_name_open_no_application() {
    let mut desk = links(&[]);
    desk.screen.elements = buttons(&["Plans", "Plans"]);
    desk.check(&[("open plans", "ask"), ("open plans please", "ask")]);
    let _model = desk.model(json!({"id": "c2"}));
    for request in ["open plans", "open plans please"] {
        desk.fresh();
        let got = desk.think(request);
        assert!(idle(&got) || got == "press Plans", "{request}: {got}");
    }
}
