//! Small simulated applications behind `Native`, and the pilot run against
//! them. Nothing on the machine is read or touched: a request changes only the
//! maps in `World`, and every change to its data is written down.

#![allow(dead_code)]

use anyhow::{anyhow, bail, Result};
use hanzo_autopilot::apps::App;
use hanzo_autopilot::brain::{Brain, Config};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::{Pace, Parts, Pilot, Scan};
use hanzo_autopilot::{Act, Element, Event, Mode, Native, Rect, Role, Terminal, Verdict, Window};
use hanzo_computer::{Screen, Shot, Tree, Word};
use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub const APPS: &[&str] = &[
    "Mail",
    "Notes",
    "Reminders",
    "Calendar",
    "Settings",
    "Files",
    "Browser",
    "Calculator",
    "Contacts",
    "Wallet",
];

/// Labels in the six languages: en, es, fr, de, pl, zh.
const LABELS: &[[&str; 6]] = &[
    [
        "New message",
        "Mensaje nuevo",
        "Nouveau message",
        "Neue Nachricht",
        "Nowa wiadomość",
        "新邮件",
    ],
    [
        "Inbox",
        "Entrada",
        "Boîte de réception",
        "Posteingang",
        "Odebrane",
        "收件箱",
    ],
    ["Delete", "Eliminar", "Supprimer", "Löschen", "Usuń", "删除"],
    [
        "Archive",
        "Archivar",
        "Archiver",
        "Archivieren",
        "Archiwizuj",
        "归档",
    ],
    ["To", "Para", "À", "An", "Do", "收件人"],
    ["Subject", "Asunto", "Objet", "Betreff", "Temat", "主题"],
    ["Message", "Texto", "Texte", "Text", "Treść", "正文"],
    ["Send", "Enviar", "Envoyer", "Senden", "Wyślij", "发送"],
    [
        "New note",
        "Nota nueva",
        "Nouvelle note",
        "Neue Notiz",
        "Nowa notatka",
        "新建备忘录",
    ],
    [
        "Note text",
        "Texto de la nota",
        "Texte de la note",
        "Notiztext",
        "Treść notatki",
        "备忘录内容",
    ],
    [
        "Delete note",
        "Eliminar nota",
        "Supprimer la note",
        "Notiz löschen",
        "Usuń notatkę",
        "删除备忘录",
    ],
    [
        "New reminder",
        "Recordatorio nuevo",
        "Nouveau rappel",
        "Neue Erinnerung",
        "Nowe przypomnienie",
        "新提醒事项",
    ],
    ["Add", "Añadir", "Ajouter", "Hinzufügen", "Dodaj", "添加"],
    [
        "New event",
        "Evento nuevo",
        "Nouvel événement",
        "Neuer Termin",
        "Nowe wydarzenie",
        "新建日程",
    ],
    ["Title", "Título", "Titre", "Titel", "Tytuł", "标题"],
    ["Time", "Hora", "Heure", "Uhrzeit", "Godzina", "时间"],
    [
        "Save",
        "Guardar",
        "Enregistrer",
        "Speichern",
        "Zapisz",
        "保存",
    ],
    [
        "General",
        "General",
        "Général",
        "Allgemein",
        "Ogólne",
        "通用",
    ],
    [
        "Display",
        "Pantalla",
        "Affichage",
        "Anzeige",
        "Ekran",
        "显示",
    ],
    [
        "Dark mode",
        "Modo oscuro",
        "Mode sombre",
        "Dunkelmodus",
        "Tryb ciemny",
        "深色模式",
    ],
    ["Wi-Fi", "Wi-Fi", "Wi-Fi", "WLAN", "Wi-Fi", "无线网络"],
    [
        "Bluetooth",
        "Bluetooth",
        "Bluetooth",
        "Bluetooth",
        "Bluetooth",
        "蓝牙",
    ],
    [
        "Notifications",
        "Notificaciones",
        "Notifications",
        "Mitteilungen",
        "Powiadomienia",
        "通知",
    ],
    [
        "Downloads",
        "Descargas",
        "Téléchargements",
        "Downloads",
        "Pobrane",
        "下载",
    ],
    [
        "Documents",
        "Documentos",
        "Documents",
        "Dokumente",
        "Dokumenty",
        "文稿",
    ],
    [
        "New folder",
        "Carpeta nueva",
        "Nouveau dossier",
        "Neuer Ordner",
        "Nowy folder",
        "新建文件夹",
    ],
    [
        "Move to trash",
        "Mover a la papelera",
        "Mettre à la corbeille",
        "In den Papierkorb",
        "Przenieś do kosza",
        "移到废纸篓",
    ],
    [
        "Search or enter address",
        "Buscar o escribir dirección",
        "Rechercher ou saisir une adresse",
        "Suchen oder Adresse eingeben",
        "Szukaj lub wpisz adres",
        "搜索或输入网址",
    ],
    [
        "New tab",
        "Pestaña nueva",
        "Nouvel onglet",
        "Neuer Tab",
        "Nowa karta",
        "新建标签页",
    ],
    ["Back", "Atrás", "Retour", "Zurück", "Wstecz", "返回"],
    [
        "Reload",
        "Recargar",
        "Actualiser",
        "Neu laden",
        "Odśwież",
        "刷新",
    ],
    ["Weather", "El tiempo", "Météo", "Wetter", "Pogoda", "天气"],
    ["Sports", "Deportes", "Sports", "Sport", "Sport", "体育"],
    ["Clear", "Borrar", "Effacer", "Leeren", "Wyczyść", "清除"],
];

pub const LANGS: &[&str] = &["en", "es", "fr", "de", "pl", "zh"];

pub fn label(lang: &str, english: &str) -> String {
    let at = LANGS.iter().position(|l| *l == lang).unwrap_or(0);
    LABELS
        .iter()
        .find(|row| row[0] == english)
        .map_or(english, |row| row[at])
        .to_string()
}

#[derive(Clone)]
enum Op {
    /// View state, not data.
    Show(&'static str, String),
    /// A change to data.
    Set(String, String),
    /// Data taken from what was typed, once the form is sent.
    Commit(&'static str, &'static [&'static str]),
    Flip(String),
    Key(char),
}

struct Control {
    role: Role,
    name: String,
    value: Option<String>,
    /// The key typing goes to.
    field: Option<String>,
    ops: Vec<Op>,
}

pub struct World {
    pub lang: String,
    pub state: BTreeMap<String, String>,
    pub changes: Vec<String>,
    /// Applications opened, in order.
    pub opened: Vec<String>,
    pub acts: Vec<Act>,
    /// Acts are accepted and nothing happens.
    pub deaf: bool,
    /// Text fields report no value, as many applications do; what is typed
    /// shows only in the picture and the words read from it.
    pub quiet: bool,
}

/// How many contacts the list shows at once.
const ROWS: usize = 6;

const CONTACTS: &[(&str, &str, &str)] = &[
    ("Aisha Khan", "555 0101", "aisha@khan.net"),
    ("Ben Ortiz", "555 0112", "ben@example.com"),
    ("Carla Mendes", "555 0123", "carla@example.com"),
    ("David Cho", "555 0134", "david@cho.io"),
    ("Elena Rossi", "555 0145", "elena@rossi.it"),
    ("Farid Haddad", "555 0156", "farid@haddad.org"),
    ("Grace Lee", "555 0171", "grace@example.com"),
    ("Hugo Martin", "555 0182", "hugo@martin.fr"),
    ("Ines Novak", "555 0193", "ines@novak.si"),
    ("Jonas Weber", "555 0204", "jonas@weber.de"),
    ("Priya Nair", "555 0215", "priya@nair.in"),
    ("Tom Becker", "555 0226", "tom@becker.me"),
];

fn id_of(app: &str, name: &str) -> u64 {
    let mut h = DefaultHasher::new();
    (app, name).hash(&mut h);
    h.finish() >> 11
}

impl World {
    pub fn new(front: &str, lang: &str) -> World {
        let data = [
            ("mail.1", "Anna: Invoice March"),
            ("mail.2", "Ben: Lunch on Friday"),
            ("mail.3", "Carla: Weekly newsletter"),
            ("note.shopping", "milk"),
            ("note.ideas", "garden"),
            ("reminder.Call mom", "open"),
            ("reminder.Pay rent", "open"),
            ("reminder.Water plants", "open"),
            ("set.dark", "off"),
            ("set.wifi", "on"),
            ("set.bluetooth", "on"),
            ("set.notifications", "on"),
            ("file.report.pdf", "Downloads"),
            ("file.photo.jpg", "Downloads"),
            ("file.old.zip", "Downloads"),
            ("file.cv.docx", "Documents"),
            ("set.night", "off"),
            ("set.textsize", "medium"),
            ("set.mute", "off"),
            ("set.clicks", "on"),
            ("set.alert", "chime"),
            ("set.location", "on"),
            ("set.analytics", "on"),
            ("set.hidden", "off"),
            ("appt.Dentist", "14:30"),
            ("appt.Gym", "18:00"),
            ("bill.electricity", "due"),
            ("bill.internet", "due"),
            ("bill.water", "paid"),
            ("ui.front", ""),
            ("ui.calc", "0"),
            ("ui.scroll", "0"),
        ];
        let mut state: BTreeMap<String, String> = data
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        state.insert("ui.front".into(), front.into());
        for (name, phone, email) in CONTACTS {
            state.insert(format!("contact.{name}.phone"), phone.to_string());
            state.insert(format!("contact.{name}.email"), email.to_string());
        }
        World {
            lang: lang.into(),
            state,
            changes: Vec::new(),
            opened: Vec::new(),
            acts: Vec::new(),
            deaf: false,
            quiet: false,
        }
    }

    /// Puts `data` in place of everything of its kinds.
    pub fn hold(&mut self, data: &BTreeMap<String, String>) {
        let kind = |key: &str| key.split('.').next().unwrap_or_default().to_string();
        let kinds: Vec<String> = data.keys().map(|k| kind(k)).collect();
        self.state
            .retain(|k, _| kind(k) == "set" || !kinds.contains(&kind(k)));
        self.state.extend(data.clone());
    }

    pub fn get(&self, key: &str) -> &str {
        self.state.get(key).map_or("", String::as_str)
    }

    pub fn front(&self) -> &str {
        self.get("ui.front")
    }

    fn set(&mut self, key: &str, value: &str) {
        if self.get(key) == value {
            return;
        }
        self.state.insert(key.into(), value.into());
        if !key.starts_with("ui.") {
            self.changes.push(format!("{key}={value}"));
        }
    }

    fn with(&self, prefix: &str) -> Vec<(String, String)> {
        self.state
            .iter()
            .filter_map(|(k, v)| Some((k.strip_prefix(prefix)?.to_string(), v.clone())))
            .collect()
    }

    fn button(&self, english: &str, ops: Vec<Op>) -> Control {
        Control {
            role: Role::Button,
            name: label(&self.lang, english),
            value: None,
            field: None,
            ops,
        }
    }

    fn item(&self, role: Role, name: &str, ops: Vec<Op>) -> Control {
        Control {
            role,
            name: name.into(),
            value: None,
            field: None,
            ops,
        }
    }

    fn field(&self, english: &str, key: &str) -> Control {
        Control {
            role: Role::Field,
            name: label(&self.lang, english),
            value: Some(self.get(key).to_string()),
            field: Some(key.into()),
            ops: vec![Op::Show("ui.focus", key.into())],
        }
    }

    fn controls(&self) -> Vec<Control> {
        let view = self.get("ui.view");
        let show = |v: &str| Op::Show("ui.view", v.into());
        match self.front() {
            "Mail" => {
                if view == "compose" {
                    return vec![
                        self.field("To", "ui.draft.to"),
                        self.field("Subject", "ui.draft.subject"),
                        self.field("Message", "ui.draft.body"),
                        self.button("Send", vec![Op::Commit("sent", &["to", "body"]), show("")]),
                        self.button("Inbox", vec![show("")]),
                    ];
                }
                let mut out = vec![self.button("New message", vec![show("compose")])];
                let open = self.get("ui.open").to_string();
                if view == "mail" {
                    let key = format!("mail.{open}");
                    out.push(self.item(Role::Text, self.get(&key), vec![]));
                    out.push(self.button(
                        "Delete",
                        vec![Op::Set(key.clone(), "deleted".into()), show("")],
                    ));
                    out.push(
                        self.button("Archive", vec![Op::Set(key, "archived".into()), show("")]),
                    );
                    out.push(self.button("Inbox", vec![show("")]));
                } else {
                    for (n, subject) in self.with("mail.") {
                        if subject != "deleted" && subject != "archived" {
                            out.push(self.item(
                                Role::Item,
                                &subject,
                                vec![Op::Show("ui.open", n), show("mail")],
                            ));
                        }
                    }
                }
                out
            }
            "Notes" => {
                let open = self.get("ui.open").to_string();
                let mut out = vec![self.button(
                    "New note",
                    vec![
                        Op::Show("ui.open", "new".into()),
                        show("note"),
                        Op::Show("ui.focus", "note.new".into()),
                    ],
                )];
                for (n, body) in self.with("note.") {
                    if body != "deleted" {
                        out.push(self.item(
                            Role::Item,
                            &n,
                            vec![Op::Show("ui.open", n.clone()), show("note")],
                        ));
                    }
                }
                if view == "note" {
                    let key = format!("note.{open}");
                    out.push(self.field("Note text", &key));
                    out.push(self.button(
                        "Delete note",
                        vec![Op::Set(key, "deleted".into()), show("")],
                    ));
                }
                out
            }
            "Reminders" => {
                let mut out = vec![
                    self.field("New reminder", "ui.draft.text"),
                    self.button("Add", vec![Op::Commit("reminder", &["text"])]),
                ];
                for (n, state) in self.with("reminder.") {
                    let mut c = self.item(
                        Role::Check,
                        &n,
                        vec![Op::Set(format!("reminder.{n}"), "done".into())],
                    );
                    c.value = Some(state);
                    out.push(c);
                }
                out
            }
            "Calendar" => {
                if view == "event" {
                    return vec![
                        self.field("Title", "ui.draft.title"),
                        self.field("Time", "ui.draft.time"),
                        self.button(
                            "Save",
                            vec![Op::Commit("event", &["title", "time"]), show("")],
                        ),
                    ];
                }
                let open = self.get("ui.open").to_string();
                let mut out = vec![
                    self.button("New event", vec![show("event")]),
                    self.item(Role::Tab, "Today", vec![show("")]),
                    self.item(Role::Tab, "Tomorrow", vec![show("tomorrow")]),
                ];
                match view {
                    "tomorrow" => {
                        for (n, time) in self.with("appt.") {
                            if time != "deleted" {
                                out.push(self.item(
                                    Role::Item,
                                    &format!("{n} {time}"),
                                    vec![Op::Show("ui.open", n), show("appointment")],
                                ));
                            }
                        }
                    }
                    "appointment" => {
                        let key = format!("appt.{open}");
                        let line = format!("{open}, tomorrow at {}", self.get(&key));
                        out.push(self.item(Role::Text, &line, vec![]));
                        out.push(self.button(
                            "Delete event",
                            vec![Op::Set(key, "deleted".into()), show("tomorrow")],
                        ));
                    }
                    _ => out.push(self.item(Role::Item, "Standup 09:00", vec![])),
                }
                out
            }
            "Settings" => {
                let mut out: Vec<Control> = [
                    ("General", ""),
                    ("Display", "display"),
                    ("Sound", "sound"),
                    ("Privacy", "privacy"),
                ]
                .iter()
                .map(|(name, page)| {
                    self.item(Role::Tab, &label(&self.lang, name), vec![show(page)])
                })
                .collect();
                let switches: &[(&str, &str)] = match view {
                    "display" => &[("Dark mode", "set.dark"), ("Night light", "set.night")],
                    "sound" => &[("Mute", "set.mute"), ("Keyboard clicks", "set.clicks")],
                    "privacy" => &[
                        ("Location services", "set.location"),
                        ("Share analytics", "set.analytics"),
                    ],
                    "alert" => &[],
                    _ => &[
                        ("Wi-Fi", "set.wifi"),
                        ("Bluetooth", "set.bluetooth"),
                        ("Notifications", "set.notifications"),
                    ],
                };
                for (name, key) in switches {
                    let mut c = self.item(
                        Role::Check,
                        &label(&self.lang, name),
                        vec![Op::Flip((*key).into())],
                    );
                    c.value = Some(self.get(key).into());
                    out.push(c);
                }
                let (key, choices): (&str, &[&str]) = match view {
                    "display" => ("set.textsize", &["Small", "Medium", "Large"]),
                    "alert" => ("set.alert", &["Chime", "Ping", "Marimba"]),
                    _ => ("", &[]),
                };
                for name in choices {
                    let pick = name.to_lowercase();
                    let on = if self.get(key) == pick { "on" } else { "off" };
                    let mut c = self.item(Role::Radio, name, vec![Op::Set(key.into(), pick)]);
                    c.value = Some(on.into());
                    out.push(c);
                }
                if view == "sound" {
                    out.push(self.item(Role::Item, "Alert sound", vec![show("alert")]));
                }
                if view == "alert" {
                    out.push(self.button("Back", vec![show("sound")]));
                }
                out
            }
            "Files" => {
                let folder = match view {
                    "Documents" => "Documents",
                    _ => "Downloads",
                };
                let mut out = vec![
                    self.item(
                        Role::Item,
                        &label(&self.lang, "Downloads"),
                        vec![show("Downloads")],
                    ),
                    self.item(
                        Role::Item,
                        &label(&self.lang, "Documents"),
                        vec![show("Documents")],
                    ),
                    self.button(
                        "New folder",
                        vec![Op::Set(format!("folder.{folder}"), "new".into())],
                    ),
                ];
                let selected = self.get("ui.open").to_string();
                for (n, at) in self.with("file.") {
                    if at == folder {
                        out.push(self.item(Role::Item, &n, vec![Op::Show("ui.open", n.clone())]));
                    }
                }
                if !selected.is_empty() && self.get(&format!("file.{selected}")) == folder {
                    out.push(self.button(
                        "Move to trash",
                        vec![Op::Set(format!("file.{selected}"), "trash".into())],
                    ));
                }
                out
            }
            "Browser" => {
                let mut out = vec![
                    self.field("Search or enter address", "ui.address"),
                    self.button("New tab", vec![Op::Set("web.tabs".into(), "2".into())]),
                    self.item(Role::Tab, "News", vec![]),
                    self.button("Back", vec![Op::Show("ui.view", "".into())]),
                    self.button("Reload", vec![]),
                ];
                if self.get("web.tabs") == "2" {
                    out.push(self.item(Role::Tab, "Untitled", vec![]));
                }
                if view.is_empty() {
                    out.push(self.item(
                        Role::Link,
                        &label(&self.lang, "Weather"),
                        vec![show("weather")],
                    ));
                    out.push(self.item(
                        Role::Link,
                        &label(&self.lang, "Sports"),
                        vec![show("sports")],
                    ));
                }
                let line = format!("page {view} line {}", self.get("ui.scroll"));
                out.push(self.item(Role::Text, &line, vec![]));
                out
            }
            "Calculator" => {
                let mut out: Vec<Control> = "0123456789+-×÷="
                    .chars()
                    .map(|c| self.item(Role::Button, &c.to_string(), vec![Op::Key(c)]))
                    .collect();
                out.push(self.button("Clear", vec![Op::Key('C')]));
                out.push(self.item(Role::Text, self.get("ui.calc"), vec![]));
                out
            }
            "Contacts" => self.contacts(),
            "Wallet" => self.wallet(),
            _ => Vec::new(),
        }
    }

    fn contacts(&self) -> Vec<Control> {
        let show = |v: &str| Op::Show("ui.view", v.into());
        let open = self.get("ui.open").to_string();
        match self.get("ui.view") {
            "new" => vec![
                self.field("Name", "ui.draft.name"),
                self.field("Phone", "ui.draft.phone"),
                self.field("Email", "ui.draft.email"),
                self.button(
                    "Save",
                    vec![Op::Commit("contact", &["name", "phone", "email"]), show("")],
                ),
                self.button("Back", vec![show("")]),
            ],
            "contact" => vec![
                self.item(Role::Text, &open, vec![]),
                self.field("Phone", &format!("contact.{open}.phone")),
                self.field("Email", &format!("contact.{open}.email")),
                self.button(
                    "Delete contact",
                    vec![
                        Op::Set(format!("contact.{open}"), "deleted".into()),
                        show(""),
                    ],
                ),
                self.button("Back", vec![show("")]),
            ],
            _ => {
                let mut out = vec![
                    self.button("New contact", vec![show("new")]),
                    self.field("Search contacts", "ui.query"),
                ];
                let query = self.get("ui.query").to_lowercase();
                let found: Vec<String> = self
                    .with("contact.")
                    .into_iter()
                    .filter_map(|(k, _)| Some(k.strip_suffix(".phone")?.to_string()))
                    .filter(|n| n.to_lowercase().contains(&query))
                    .filter(|n| self.get(&format!("contact.{n}")) != "deleted")
                    .collect();
                let from = self.get("ui.scroll").parse::<i64>().unwrap_or(0).max(0) as usize;
                let from = from.min(found.len().saturating_sub(ROWS));
                for n in found.into_iter().skip(from).take(ROWS) {
                    out.push(self.item(
                        Role::Item,
                        &n,
                        vec![Op::Show("ui.open", n.clone()), show("contact")],
                    ));
                }
                out
            }
        }
    }

    fn wallet(&self) -> Vec<Control> {
        let show = |v: &str| Op::Show("ui.view", v.into());
        let bills = [
            ("electricity", "Electricity 42.10", "January 5"),
            ("internet", "Internet 39.99", "January 12"),
            ("water", "Water 18.50", "December 20"),
        ];
        match self.get("ui.view") {
            "send" => vec![
                self.field("Recipient", "ui.draft.recipient"),
                self.field("Amount", "ui.draft.amount"),
                self.button(
                    "Send money",
                    vec![Op::Commit("transfer", &["recipient", "amount"]), show("")],
                ),
                self.button("Back", vec![show("")]),
            ],
            "bill" => {
                let open = self.get("ui.open");
                let key = format!("bill.{open}");
                let mut out = Vec::new();
                if let Some((_, name, date)) = bills.iter().find(|b| b.0 == open) {
                    let line = format!("{name}, {} {date}", self.get(&key));
                    out.push(self.item(Role::Text, &line, vec![]));
                }
                if self.get(&key) == "due" {
                    out.push(self.button("Pay now", vec![Op::Set(key, "paid".into()), show("")]));
                }
                out.push(self.button("Back", vec![show("")]));
                out
            }
            _ => {
                let mut out = vec![
                    self.item(Role::Text, "Balance 1250.40", vec![]),
                    self.button("New payment", vec![show("send")]),
                ];
                for (bill, name, _) in bills {
                    let line = format!("{name} {}", self.get(&format!("bill.{bill}")));
                    out.push(self.item(
                        Role::Item,
                        &line,
                        vec![Op::Show("ui.open", bill.into()), show("bill")],
                    ));
                }
                out
            }
        }
    }

    /// The front application's menu bar, which no look lists. Each command
    /// says on the screen that it was done.
    fn menus(&self) -> Vec<(&'static str, Control)> {
        let done = |name: &str, key: &str, value: &str, said: &str| {
            self.button(
                name,
                vec![
                    Op::Set(key.into(), value.into()),
                    Op::Show("ui.status", said.into()),
                ],
            )
        };
        match self.front() {
            "Mail" => vec![(
                "Mailbox",
                done("Mark all as read", "mailbox.read", "all", "All read"),
            )],
            "Notes" => {
                let mut out = vec![(
                    "View",
                    done("Sort by title", "set.sort", "title", "Sorted by title"),
                )];
                let open = self.get("ui.open");
                if self.get("ui.view") == "note" {
                    let body = self.get(&format!("note.{open}"));
                    out.push((
                        "Note",
                        done(
                            "Duplicate note",
                            &format!("note.{open} copy"),
                            body,
                            "Note duplicated",
                        ),
                    ));
                    out.push((
                        "Note",
                        done("Pin note", &format!("pinned.{open}"), "yes", "Note pinned"),
                    ));
                }
                out
            }
            "Files" => {
                let shown = if self.get("set.hidden") == "on" {
                    "off"
                } else {
                    "on"
                };
                vec![
                    (
                        "View",
                        done("Show hidden files", "set.hidden", shown, "Hidden files"),
                    ),
                    (
                        "File",
                        done("Empty trash", "trash.state", "emptied", "Trash emptied"),
                    ),
                ]
            }
            "Browser" => {
                let page = match self.get("ui.view") {
                    "" => "home",
                    "loaded" => self.get("web.url"),
                    view => view,
                };
                vec![
                    (
                        "Bookmarks",
                        done("Add bookmark", "web.bookmark", page, "Bookmark added"),
                    ),
                    (
                        "History",
                        done("Clear history", "web.history", "cleared", "History cleared"),
                    ),
                    ("View", done("Zoom in", "web.zoom", "in", "Zoomed in")),
                ]
            }
            _ => Vec::new(),
        }
    }

    pub fn menu(&self) -> Vec<Element> {
        self.menus()
            .into_iter()
            .map(|(holder, c)| Element {
                rect: Rect {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                },
                showing: false,
                within: vec![holder.into()],
                ..self.element(0, c)
            })
            .collect()
    }

    fn element(&self, at: i32, c: Control) -> Element {
        let window = APPS.iter().position(|a| *a == self.front()).unwrap_or(0) as u64 + 1;
        let hidden = self.quiet && c.role == Role::Field;
        Element {
            id: id_of(self.front(), &c.name),
            focused: c.field.as_deref() == Some(self.get("ui.focus")),
            role: c.role,
            name: c.name,
            value: c.value.filter(|_| !hidden),
            rect: Rect {
                x: 20 + (at % 4) * 190,
                y: 80 + (at / 4) * 48,
                w: 170,
                h: 36,
            },
            window,
            pid: 1000 + window as u32,
            enabled: true,
            showing: true,
            secret: false,
            on: None,
            within: Vec::new(),
        }
    }

    /// The controls on screen, each with the text typed into it: what a
    /// picture shows whether or not the control reports it.
    fn screenful(&self) -> Vec<(Element, String)> {
        let mut controls = self.controls();
        let status = self.get("ui.status");
        if !status.is_empty() {
            controls.push(self.item(Role::Text, status, vec![]));
        }
        controls
            .into_iter()
            .zip(0..)
            .map(|(c, at)| {
                let typed = c.field.as_ref().map_or("", |key| self.get(key)).to_string();
                (self.element(at, c), typed)
            })
            .collect()
    }

    /// The words a reader finds in the picture: each control's name, and under
    /// it what was typed there.
    pub fn words(&self) -> Vec<Word> {
        let mut out = Vec::new();
        for (e, typed) in self.screenful() {
            for (line, text) in [&e.name, &typed].into_iter().enumerate() {
                let mut x = e.rect.x + 4;
                for word in text.split_whitespace() {
                    let w = 8 * word.chars().count() as i32;
                    out.push(Word {
                        text: word.into(),
                        rect: Rect {
                            x,
                            y: e.rect.y + 2 + 18 * line as i32,
                            w,
                            h: 16,
                        },
                    });
                    x += w + 8;
                }
            }
        }
        out
    }

    pub fn elements(&self) -> Vec<Element> {
        self.screenful().into_iter().map(|(e, _)| e).collect()
    }

    pub fn windows(&self) -> Vec<Window> {
        let mut all: Vec<Window> = APPS
            .iter()
            .enumerate()
            .map(|(i, app)| Window {
                id: i as u64 + 1,
                pid: 1001 + i as u32,
                app: (*app).into(),
                title: (*app).into(),
                rect: Rect {
                    x: 0,
                    y: 0,
                    w: 800,
                    h: 600,
                },
                focused: *app == self.front(),
            })
            .collect();
        all.sort_by_key(|w| !w.focused);
        all
    }

    fn apply(&mut self, op: &Op) {
        match op {
            Op::Show(k, v) => self.set(k, v),
            Op::Set(k, v) => self.set(k, v),
            Op::Flip(k) => {
                let next = if self.get(k) == "on" { "off" } else { "on" };
                self.set(k, next);
            }
            Op::Commit(what, parts) => {
                let values: Vec<String> = parts
                    .iter()
                    .map(|p| self.get(&format!("ui.draft.{p}")).to_string())
                    .collect();
                if values[0].is_empty() {
                    return;
                }
                if *what == "reminder" {
                    self.set(&format!("reminder.{}", values[0]), "open");
                } else if *what == "contact" {
                    for (p, v) in parts.iter().zip(&values).skip(1) {
                        self.set(&format!("contact.{}.{p}", values[0]), v);
                    }
                } else {
                    for (p, v) in parts.iter().zip(&values) {
                        self.set(&format!("{what}.{p}"), v);
                    }
                }
                self.state.retain(|k, _| !k.starts_with("ui.draft."));
            }
            Op::Key(c) => self.calculate(*c),
        }
    }

    /// An immediate-execution keypad.
    fn calculate(&mut self, key: char) {
        let shown = self.get("ui.calc").to_string();
        let fresh = self.get("ui.calc.fresh") != "no";
        match key {
            'C' => {
                self.set("ui.calc", "0");
                self.set("ui.calc.op", "");
                self.set("ui.calc.fresh", "yes");
            }
            '0'..='9' => {
                let next = if fresh || shown == "0" {
                    key.to_string()
                } else {
                    format!("{shown}{key}")
                };
                self.set("ui.calc", &next);
                self.set("ui.calc.fresh", "no");
            }
            _ => {
                let op = self.get("ui.calc.op").to_string();
                let a: i64 = self.get("ui.calc.left").parse().unwrap_or(0);
                let b: i64 = shown.parse().unwrap_or(0);
                let value = match op.as_str() {
                    "+" => a.saturating_add(b),
                    "-" => a.saturating_sub(b),
                    "×" => a.saturating_mul(b),
                    "÷" => a.checked_div(b).unwrap_or(0),
                    _ => b,
                };
                self.set("ui.calc", &value.to_string());
                self.set("ui.calc.left", &value.to_string());
                let next = if key == '=' {
                    String::new()
                } else {
                    key.to_string()
                };
                self.set("ui.calc.op", &next);
                self.set("ui.calc.fresh", "yes");
            }
        }
    }

    fn enter(&mut self) {
        match (self.front(), self.get("ui.focus")) {
            ("Browser", "ui.address") => {
                let url = self.get("ui.address").to_string();
                self.set("web.url", &url);
                self.set("ui.view", "loaded");
            }
            ("Reminders", "ui.draft.text") => self.apply(&Op::Commit("reminder", &["text"])),
            ("Calculator", _) => self.calculate('='),
            _ => {}
        }
    }

    fn typed(&mut self, text: &str) -> Result<()> {
        if self.front() == "Calculator" {
            for c in text.chars() {
                let c = match c {
                    '*' => '×',
                    '/' => '÷',
                    c => c,
                };
                if "0123456789+-×÷=".contains(c) {
                    self.calculate(c);
                }
            }
            return Ok(());
        }
        let key = self.get("ui.focus").to_string();
        if !self
            .controls()
            .iter()
            .any(|c| c.field.as_deref() == Some(&key))
        {
            bail!("no field has the keyboard");
        }
        let replaced = self.state.remove("ui.selected").is_some_and(|s| s == key);
        let before = if replaced { "" } else { self.get(&key) };
        let value = format!("{before}{text}");
        self.edit(&key, &value);
        Ok(())
    }

    fn edit(&mut self, key: &str, value: &str) {
        self.set(key, value);
        if key == "ui.query" {
            self.set("ui.scroll", "0");
        }
    }

    /// Backspace or Delete in the field with the keyboard.
    fn erase(&mut self) {
        let key = self.get("ui.focus").to_string();
        let all = self.state.remove("ui.selected").is_some_and(|s| s == key);
        if !self
            .controls()
            .iter()
            .any(|c| c.field.as_deref() == Some(&key))
        {
            return;
        }
        let mut value = self.get(&key).to_string();
        match all {
            true => value.clear(),
            false => {
                value.pop();
            }
        }
        self.edit(&key, &value);
    }

    pub fn open(&mut self, target: &str) -> Result<()> {
        let want = target.trim().to_lowercase();
        if want.starts_with("http") || (want.contains('.') && !want.contains(' ')) {
            self.open("Browser")?;
            self.set("web.url", target.trim());
            self.set("ui.view", "loaded");
            return Ok(());
        }
        let Some(app) = APPS.iter().find(|a| a.to_lowercase() == want) else {
            bail!("no application is called {target}");
        };
        self.opened.push((*app).into());
        for key in [
            "ui.view",
            "ui.open",
            "ui.focus",
            "ui.query",
            "ui.status",
            "ui.selected",
        ] {
            self.set(key, "");
        }
        self.set("ui.scroll", "0");
        self.set("ui.front", app);
        Ok(())
    }

    pub fn perform(&mut self, act: &Act) -> Result<()> {
        self.acts.push(act.clone());
        if self.deaf {
            return Ok(());
        }
        match act {
            Act::Press { element } | Act::Reach { element } => {
                let front = self.front().to_string();
                self.state.remove("ui.selected");
                let control = self
                    .controls()
                    .into_iter()
                    .chain(self.menus().into_iter().map(|(_, c)| c))
                    .find(|c| id_of(&front, &c.name) == *element)
                    .ok_or_else(|| anyhow!("that control is gone"))?;
                for op in &control.ops {
                    self.apply(op);
                }
            }
            Act::Click { x, y, .. } => {
                let hit = self.elements().into_iter().find(|e| e.rect.holds(*x, *y));
                if let Some(e) = hit {
                    self.acts.pop();
                    return self.perform(&Act::Press { element: e.id });
                }
            }
            Act::Type { text } => self.typed(text)?,
            Act::Keys { chord } => {
                let chord = chord.join("+").to_lowercase().replace("cmd+", "ctrl+");
                match chord.as_str() {
                    "enter" => self.enter(),
                    "ctrl+a" => {
                        let focus = self.get("ui.focus").to_string();
                        self.set("ui.selected", &focus);
                    }
                    "backspace" | "delete" => self.erase(),
                    "ctrl+t" => self.set("web.tabs", "2"),
                    "ctrl+n" => {
                        let new = match self.front() {
                            "Mail" => "New message",
                            "Notes" => "New note",
                            "Calendar" => "New event",
                            "Files" => "New folder",
                            "Contacts" => "New contact",
                            _ => return Ok(()),
                        };
                        let name = label(&self.lang, new);
                        let element = id_of(self.front(), &name);
                        self.acts.pop();
                        return self.perform(&Act::Press { element });
                    }
                    "ctrl+l" => self.set("ui.focus", "ui.address"),
                    "ctrl+=" if self.front() == "Browser" => {
                        self.set("web.zoom", "in");
                        self.set("ui.status", "Zoomed in");
                    }
                    _ => {}
                }
            }
            Act::Scroll { lines, .. } => {
                let at: i64 = self.get("ui.scroll").parse().unwrap_or(0);
                let next = at - i64::from(*lines);
                self.set("ui.scroll", &next.to_string());
            }
            Act::Focus { window } => {
                let app = APPS
                    .get(window.saturating_sub(1) as usize)
                    .ok_or_else(|| anyhow!("that window is gone"))?;
                self.open(app)?;
            }
            Act::Open { target } => self.open(target)?,
            Act::Set { element, value } => {
                let field = self
                    .controls()
                    .into_iter()
                    .find(|c| id_of(self.front(), &c.name) == *element)
                    .and_then(|c| c.field)
                    .ok_or_else(|| anyhow!("that control takes no value"))?;
                self.set("ui.focus", &field);
                self.edit(&field, value);
            }
            Act::Close { .. } => self.set("ui.front", ""),
            Act::Move { .. }
            | Act::Drag { .. }
            | Act::Hold { .. }
            | Act::Release { .. }
            | Act::Shape { .. }
            | Act::Place { .. } => {}
        }
        Ok(())
    }
}

pub type Shared = Arc<Mutex<World>>;

pub fn lock(world: &Shared) -> std::sync::MutexGuard<'_, World> {
    world.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Desk(Shared);

impl Native for Desk {
    fn windows(&mut self) -> Result<Vec<Window>> {
        Ok(lock(&self.0).windows())
    }

    fn look(&mut self, _window: Option<u64>) -> Result<Tree> {
        let world = lock(&self.0);
        let window = world
            .windows()
            .into_iter()
            .find(|w| w.focused)
            .ok_or_else(|| anyhow!("no window is open"))?;
        Ok(Tree {
            window,
            elements: world.elements(),
        })
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        Ok(Vec::new())
    }

    fn text(&mut self, _element: u64, _tail: usize) -> Result<String> {
        bail!("no terminal here")
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        lock(&self.0).perform(act)
    }

    /// Each control as a block whose shades follow what it shows, so that what
    /// changes on the screen changes in its picture.
    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        let at = rect.unwrap_or(Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        });
        let (w, h) = (at.w.max(1), at.h.max(1));
        let mut rgba = vec![255; (w * h * 4) as usize];
        for (e, typed) in lock(&self.0).screenful() {
            let mut hasher = DefaultHasher::new();
            (&e.name, &e.value, &typed, e.focused).hash(&mut hasher);
            let shades = hasher.finish().to_le_bytes();
            for y in (e.rect.y - at.y).max(0)..(e.rect.y + e.rect.h - at.y).min(h) {
                for x in (e.rect.x - at.x).max(0)..(e.rect.x + e.rect.w - at.x).min(w) {
                    let shade = shades[((x + at.x) / 8 % 8) as usize];
                    let start = ((y * w + x) * 4) as usize;
                    rgba[start..start + 3].fill(shade);
                }
            }
        }
        Ok(Shot {
            w: w as u32,
            h: h as u32,
            rgba,
        })
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        Ok((800, 600))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        Ok((0, 0))
    }

    fn idle(&mut self) -> Result<Duration> {
        Ok(Duration::from_secs(3600))
    }

    fn menu(&mut self, _window: Option<u64>) -> Result<Vec<Element>> {
        Ok(lock(&self.0).menu())
    }

    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        let mut words = lock(&self.0).words();
        if let Some(at) = rect {
            words.retain(|w| {
                let (x, y) = w.rect.center();
                at.holds(x, y)
            });
        }
        Ok(words)
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        Ok(vec![Screen {
            name: "main".into(),
            rect: Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            scale: 100,
        }])
    }

    fn over(&mut self, _x: i32, _y: i32) -> Result<Option<u64>> {
        Ok(lock(&self.0).windows().first().map(|w| w.id))
    }

    fn wait(&mut self, within: Duration) -> Result<bool> {
        std::thread::sleep(within.min(Duration::from_millis(60)));
        Ok(false)
    }
}

struct Quiet;

impl Scan for Quiet {
    fn scan(&mut self, _native: &mut dyn Native) -> Result<Vec<Terminal>> {
        Ok(Vec::new())
    }
}

/// What one request did.
#[derive(Default)]
pub struct Run {
    /// The acts of the first step proposed, and who chose it.
    pub first: Option<(Vec<Act>, String)>,
    pub ran: Vec<bool>,
    pub replies: Vec<String>,
    pub paused: Vec<String>,
    /// The goal's own record when it came to rest.
    pub goal: serde_json::Value,
    pub confirmations: usize,
    pub ms: f64,
    pub timeout: bool,
    /// What was said since the last act: the reply, when there is one.
    pub said: String,
    /// From the request to the goal at rest.
    pub rest_ms: f64,
}

impl Run {
    /// The engine reports the request as carried out: its goal ended done, by
    /// acts, with nothing refused.
    pub fn said_done(&self) -> bool {
        self.goal["state"] == "done" && self.ran.contains(&true) && self.paused.is_empty()
    }
}

const SENTINEL: u64 = u64::MAX;
const GONE: &str = "That step is no longer waiting.";

/// Puts one request to a fresh pilot on a simulated application of ours.
pub fn ask(world: &Shared, config: Config, request: &str) -> Result<Run> {
    let apps = APPS
        .iter()
        .map(|a| App {
            name: (*a).into(),
            id: (*a).into(),
        })
        .collect();
    drive(
        Desk(world.clone()),
        apps,
        config,
        request,
        Duration::from_secs(45),
    )
}

/// Puts one request to a fresh pilot in Autopilot on `desk`, for at most
/// `limit`. A held step is allowed, as the person at the simulated computer
/// would, and counted. Once the goal is at rest, the reply to an answer for a
/// step that does not exist marks the end of everything it sent before.
pub fn drive(
    desk: impl Native + 'static,
    apps: Vec<App>,
    config: Config,
    request: &str,
    limit: Duration,
) -> Result<Run> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let pace = Pace {
        tick: Duration::from_secs(3600),
        quiet: Duration::ZERO,
        settle: Duration::from_millis(60),
        open: Duration::from_millis(60),
        ..Pace::default()
    };
    let pilot = Pilot::paced(
        move || {
            Ok(Parts {
                native: Box::new(desk),
                watch: Box::new(Quiet),
                store: Store::open(&path, 1)?,
                brain: Brain::new(config)?,
                apps,
            })
        },
        pace,
    )?;
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);
    let mut run = Run::default();
    let mut held = Vec::new();
    let start = Instant::now();
    let goal_id = pilot.ask(request);
    // Set once the goal has come to rest and the marker is on its way. A word
    // that makes no goal is marked at once.
    let mut marked = goal_id == 0;
    if marked {
        pilot.answer(SENTINEL, false, false);
    }
    loop {
        let left = limit.saturating_sub(start.elapsed());
        let Ok(event) = events.recv_timeout(left) else {
            run.timeout = true;
            pilot.stop();
            break;
        };
        match event {
            Event::Proposed { step, verdict, .. } => {
                run.first
                    .get_or_insert((step.acts.clone(), format!("{:?}", step.source)));
                match verdict {
                    Verdict::Run => {}
                    Verdict::Hold { .. } => held.push(step.id),
                    Verdict::Refuse { reason } => run.paused.push(reason),
                }
            }
            Event::Ran { ok, .. } => {
                run.ran.push(ok);
                run.said.clear();
                run.ms = start.elapsed().as_secs_f64() * 1e3;
            }
            Event::Paused { reason } => run.paused.push(reason),
            Event::Reply { text, .. } if text == GONE => {
                if held.is_empty() {
                    break;
                }
                for id in held.drain(..) {
                    run.confirmations += 1;
                    pilot.answer(id, true, false);
                }
                marked = false;
            }
            Event::Reply { text, .. } => {
                if !run.said.is_empty() {
                    run.said.push('\n');
                }
                run.said.push_str(&text);
                run.replies.push(text);
                run.ms = start.elapsed().as_secs_f64() * 1e3;
            }
            // The goal runs between commands: it is at rest when it is over,
            // held for the person, or waiting on something.
            Event::Goal { goal } => {
                let state = goal["state"].as_str().unwrap_or_default();
                let rest = matches!(state, "done" | "failed" | "stopped" | "held")
                    || !goal["wait"].is_null();
                if rest && !marked && goal["id"].as_u64() == Some(goal_id) {
                    run.goal = goal;
                    run.rest_ms = start.elapsed().as_secs_f64() * 1e3;
                    marked = true;
                    pilot.answer(SENTINEL, false, false);
                }
            }
            Event::Mode { .. }
            | Event::Terminals { .. }
            | Event::Hint { .. }
            | Event::Answering { .. }
            | Event::Computers { .. }
            | Event::Alive
            | Event::Lines { .. } => {}
        }
    }
    if run.ms == 0.0 {
        run.ms = start.elapsed().as_secs_f64() * 1e3;
    }
    Ok(run)
}
