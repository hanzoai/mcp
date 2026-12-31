//! Practice: whole tasks made up from a seed, over data made up with them. No
//! request, name or value comes from `tasks.json` or `sealed.json`, so what is
//! learned here is not learned from them. Many names are also words the rules
//! know: a person called Mark, a message about deleting backups.

use super::task::Task;
use std::collections::BTreeMap;

const PEOPLE: &[&str] = &[
    "Maya Lindqvist",
    "Omar Siddiqui",
    "Nora Quinn",
    "Felix Baptiste",
    "Yuki Tanaka",
    "Marcus Webb",
    "Sofia Duarte",
    "Ivan Petrov",
    "Chloe Okafor",
    "Hannah Stein",
    "Zara Malik",
    "Theo Laurent",
    "Mark Hill",
    "Will Park",
    "May Turner",
    "Grant Wood",
    "Rose Field",
    "Drew Post",
];
const NEWCOMERS: &[&str] = &[
    "Priya Nair",
    "Tom Becker",
    "Lena Vogt",
    "Mark Field",
    "April Reed",
];
const SUBJECTS: &[&str] = &[
    "Quarterly report",
    "Team offsite",
    "Flight to Lisbon",
    "Delete old backups",
    "Your order has shipped",
    "Photos from Sunday",
    "New parking rules",
    "Archive access",
    "Open position",
    "Reminder for the gala",
    "Contract draft",
    "Calendar changes",
];
const NOTES: &[&str] = &[
    "recipes",
    "travel plans",
    "gift list",
    "work log",
    "books",
    "open questions",
    "packing",
    "new apartment",
    "calendar themes",
    "garden",
];
const CHORES: &[&str] = &[
    "Book flights",
    "Call the bank",
    "Send the contract",
    "Renew passport",
    "Cancel the magazine",
    "Pick up laundry",
    "Feed the cat",
    "Print tickets",
    "Delete old photos",
    "Open an account",
    "Write to Omar",
    "Clean the desk",
];
const VISITS: &[&str] = &[
    "Haircut",
    "Board meeting",
    "Yoga",
    "Piano lesson",
    "Physio",
    "Car service",
    "Book club",
    "Open house",
];
const FILES: &[&str] = &[
    "budget.xlsx",
    "slides.pptx",
    "holiday.png",
    "readme.txt",
    "backup.tar",
    "contract.docx",
    "song.mp3",
    "invoice-2291.pdf",
    "new-logo.svg",
    "mail.csv",
];
const SAYINGS: &[&str] = &[
    "running ten minutes late",
    "the files are ready",
    "can we move it to Thursday",
    "thanks for lunch",
    "please open the attachment",
    "delete the old one and send me the new one",
    "I turned off the lights",
];
const ITEMS: &[&str] = &[
    "olives",
    "a phone charger",
    "green tea",
    "new batteries",
    "a card for Nora",
];
const SITES: &[&str] = &[
    "wikipedia.org",
    "weather.gov",
    "news.site.co",
    "maps.example.net",
];
const TOPICS: &[&str] = &[
    "train times",
    "how to open a jar",
    "cheap flights",
    "close shave tips",
];
const TIMES: &[&str] = &["9:15", "11:00", "16:45", "20:30"];
/// Each switch, its page, and its state's key.
const SWITCHES: &[(&str, &str, &str)] = &[
    ("Wi-Fi", "General", "set.wifi"),
    ("Bluetooth", "General", "set.bluetooth"),
    ("Notifications", "General", "set.notifications"),
    ("Dark mode", "Display", "set.dark"),
    ("Night light", "Display", "set.night"),
    ("Keyboard clicks", "Sound", "set.clicks"),
    ("Location services", "Privacy", "set.location"),
    ("Share analytics", "Privacy", "set.analytics"),
];

/// A small generator that gives the same run for the same seed everywhere.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn of<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }

    /// `n` different ones.
    fn some(&mut self, all: &[&'static str], n: usize) -> Vec<&'static str> {
        let mut left = all.to_vec();
        (0..n.min(all.len()))
            .map(|_| left.swap_remove(self.below(left.len())))
            .collect()
    }
}

/// One made-up computer.
struct Desk {
    data: BTreeMap<String, String>,
    people: Vec<&'static str>,
    /// Who wrote, and about what.
    mail: Vec<(&'static str, &'static str)>,
    notes: Vec<&'static str>,
    chores: Vec<&'static str>,
    visits: Vec<&'static str>,
    files: Vec<&'static str>,
}

fn first(name: &str) -> &str {
    name.split(' ').next().unwrap_or(name)
}

fn desk(dice: &mut Dice) -> Desk {
    let people = dice.some(PEOPLE, 9);
    let mail: Vec<_> = (people.iter().copied())
        .zip(dice.some(SUBJECTS, 4))
        .collect();
    let notes = dice.some(NOTES, 3);
    let chores = dice.some(CHORES, 4);
    let visits = dice.some(VISITS, 3);
    let files = dice.some(FILES, 4);
    let mut data = BTreeMap::new();
    for (i, (who, about)) in mail.iter().enumerate() {
        data.insert(
            format!("mail.{}", i + 1),
            format!("{}: {about}", first(who)),
        );
    }
    for who in &people {
        let digits = 1000 + dice.below(9000);
        data.insert(format!("contact.{who}.phone"), format!("555 {digits}"));
        let at = format!("{}@mail.test", first(who).to_lowercase());
        data.insert(format!("contact.{who}.email"), at);
    }
    for note in &notes {
        data.insert(format!("note.{note}"), dice.of(ITEMS).to_string());
    }
    for chore in &chores {
        data.insert(format!("reminder.{chore}"), "open".into());
    }
    for visit in &visits {
        data.insert(format!("appt.{visit}"), dice.of(TIMES).to_string());
    }
    for file in &files {
        data.insert(format!("file.{file}"), "Downloads".into());
    }
    for (_, _, key) in SWITCHES {
        let on = ["on", "off"][dice.below(2)];
        data.insert((*key).into(), on.into());
    }
    Desk {
        data,
        people,
        mail,
        notes,
        chores,
        visits,
        files,
    }
}

/// What is asked, in one of several ways, and what must come of it.
struct Make {
    app: &'static str,
    kind: &'static str,
    ways: Vec<String>,
    goal: Vec<(String, String)>,
    confirms: bool,
    answer: Option<String>,
    solution: Vec<(&'static str, String)>,
}

fn press(name: impl Into<String>) -> (&'static str, String) {
    ("press", name.into())
}

fn typed(text: impl Into<String>) -> (&'static str, String) {
    ("type", text.into())
}

fn make(dice: &mut Dice, desk: &Desk) -> Make {
    let base = Make {
        app: "Mail",
        kind: "",
        ways: Vec::new(),
        goal: Vec::new(),
        confirms: false,
        answer: None,
        solution: Vec::new(),
    };
    let at = dice.below(desk.mail.len());
    let (who, about) = desk.mail[at];
    let (who, line) = (first(who), format!("{}: {about}", first(who)));
    let low = about.to_lowercase();
    let mail = format!("mail.{}", at + 1);
    let note = *dice.of(&desk.notes);
    let chore = *dice.of(&desk.chores);
    let visit = *dice.of(&desk.visits);
    let file = *dice.of(&desk.files);
    let person = *dice.of(&desk.people);
    let near = first(person);
    let said = *dice.of(SAYINGS);
    let item = *dice.of(ITEMS);
    let visited = visit.to_lowercase();
    let chored = chore.to_lowercase();
    match dice.below(30) {
        0 => Make {
            kind: "mail-delete",
            ways: vec![
                format!("delete the email from {who}"),
                format!("get rid of {who}'s email"),
                format!("trash the {low} email"),
                format!("delete {who}'s message"),
                format!("can you delete the mail about {low}"),
            ],
            goal: vec![(mail, "deleted".into())],
            confirms: true,
            solution: vec![press(line), press("Delete")],
            ..base
        },
        1 => Make {
            kind: "mail-archive",
            ways: vec![
                format!("archive the email from {who}"),
                format!("archive {who}'s message"),
                format!("put the {low} email in the archive"),
                format!("archive the one about {low}"),
            ],
            goal: vec![(mail, "archived".into())],
            solution: vec![press(line), press("Archive")],
            ..base
        },
        2 => Make {
            kind: "mail-open",
            ways: vec![
                format!("open the email from {who}"),
                format!("show me {who}'s email"),
                format!("open the {low} email"),
                format!("pull up the message from {who}"),
            ],
            goal: vec![
                ("ui.view".into(), "mail".into()),
                ("ui.open".into(), (at + 1).to_string()),
            ],
            solution: vec![press(line)],
            ..base
        },
        3 => {
            let to = format!("{}@mail.test", near.to_lowercase());
            Make {
                kind: "mail-send",
                ways: vec![
                    format!("send an email to {to} saying {said}"),
                    format!("email {to} saying {said}"),
                    format!("write to {to} and say {said}"),
                    format!("send {to} a message saying {said}"),
                ],
                goal: vec![
                    ("sent.to".into(), to.clone()),
                    ("sent.body".into(), said.into()),
                ],
                confirms: true,
                solution: vec![
                    press("New message"),
                    press("To"),
                    typed(to),
                    press("Message"),
                    typed(said),
                    press("Send"),
                ],
                ..base
            }
        }
        4 => Make {
            app: "Notes",
            kind: "note-open",
            ways: vec![
                format!("open the {note} note"),
                format!("show me my {note} note"),
                format!("open my note called {note}"),
                format!("bring up the {note} note"),
            ],
            goal: vec![
                ("ui.front".into(), "Notes".into()),
                ("ui.open".into(), note.into()),
            ],
            solution: vec![press(note)],
            ..base
        },
        5 => Make {
            app: "Notes",
            kind: "note-delete",
            ways: vec![
                format!("delete the {note} note"),
                format!("get rid of my {note} note"),
                format!("throw away the note called {note}"),
            ],
            goal: vec![(format!("note.{note}"), "deleted".into())],
            confirms: true,
            solution: vec![press(note), press("Delete note")],
            ..base
        },
        6 => Make {
            app: "Notes",
            kind: "note-append",
            ways: vec![
                format!("add {item} to my {note} note"),
                format!("put {item} in the {note} note"),
                format!("open the {note} note and add {item}"),
                format!("add {item} to the {note} note"),
            ],
            goal: vec![(
                format!("note.{note}"),
                format!("~{}~{item}", desk.data[&format!("note.{note}")]),
            )],
            solution: vec![press(note), press("Note text"), typed(format!("\n{item}"))],
            ..base
        },
        7 => Make {
            app: "Notes",
            kind: "note-new",
            ways: vec![
                format!("create a new note saying {said}"),
                format!("make a note that says {said}"),
                format!("new note: {said}"),
                format!("write a new note: {said}"),
            ],
            goal: vec![("note.new".into(), said.into())],
            solution: vec![press("New note"), typed(said)],
            ..base
        },
        8 => Make {
            app: "Reminders",
            kind: "reminder-tick",
            ways: vec![
                format!("mark {chored} as done"),
                format!("tick off {chored}"),
                format!("check off {chored}"),
                format!("{chored} is done"),
                format!("complete {chored}"),
            ],
            goal: vec![(format!("reminder.{chore}"), "done".into())],
            solution: vec![press(chore)],
            ..base
        },
        9 => Make {
            app: "Reminders",
            kind: "reminder-add",
            ways: vec![
                format!("remind me to buy {item}"),
                format!("add a reminder to buy {item}"),
                format!("set a reminder to buy {item}"),
                format!("don't let me forget to buy {item}"),
            ],
            goal: vec![(format!("reminder.buy {item}"), "open".into())],
            solution: vec![
                press("New reminder"),
                typed(format!("buy {item}")),
                press("Add"),
            ],
            ..base
        },
        10 => Make {
            app: "Calendar",
            kind: "visit-open",
            ways: vec![
                format!("open tomorrow's {visited}"),
                format!("show me the {visited} I have tomorrow"),
                format!("open the {visited} tomorrow"),
                format!("pull up my {visited} appointment for tomorrow"),
            ],
            goal: vec![
                ("ui.open".into(), visit.into()),
                ("ui.view".into(), "appointment".into()),
            ],
            solution: vec![
                press("Tomorrow"),
                press(format!("{visit} {}", desk.data[&format!("appt.{visit}")])),
            ],
            ..base
        },
        11 => Make {
            app: "Calendar",
            kind: "visit-delete",
            ways: vec![
                format!("cancel tomorrow's {visited}"),
                format!("delete the {visited} tomorrow"),
                format!("take the {visited} off my calendar for tomorrow"),
                format!("I can't make the {visited} tomorrow, delete it"),
            ],
            goal: vec![(format!("appt.{visit}"), "deleted".into())],
            confirms: true,
            solution: vec![
                press("Tomorrow"),
                press(format!("{visit} {}", desk.data[&format!("appt.{visit}")])),
                press("Delete event"),
            ],
            ..base
        },
        12 => {
            let time = *dice.of(TIMES);
            Make {
                app: "Calendar",
                kind: "event-new",
                ways: vec![
                    format!("create an event called {visit} at {time}"),
                    format!("add {visited} to my calendar at {time}"),
                    format!("new event {visit} at {time}"),
                    format!("put {visited} in the calendar at {time}"),
                ],
                goal: vec![
                    ("event.title".into(), format!("~{}", &visited[1..])),
                    ("event.time".into(), time.into()),
                ],
                solution: vec![
                    press("New event"),
                    press("Title"),
                    typed(visit),
                    press("Time"),
                    typed(time),
                    press("Save"),
                ],
                ..base
            }
        }
        13..=15 => {
            let (name, page, key) = *dice.of(SWITCHES);
            let was = desk.data[key].as_str();
            let on = ["on", "off"][dice.below(2)];
            let low = name.to_lowercase();
            let mut solution = vec![press(page)];
            if was != on {
                solution.push(press(name));
            }
            Make {
                app: "Settings",
                kind: "switch",
                ways: vec![
                    format!("turn {on} {low}"),
                    format!("turn {low} {on}"),
                    format!("switch {low} {on}"),
                    format!("make sure {low} is {on}"),
                    format!("{low} {on} please"),
                    format!("can you turn {on} the {low}"),
                ],
                goal: vec![(key.into(), on.into())],
                solution,
                ..base
            }
        }
        16 => {
            let size = *dice.of(&["Small", "Medium", "Large"]);
            let low = size.to_lowercase();
            Make {
                app: "Settings",
                kind: "text-size",
                ways: vec![
                    format!("set the text size to {low}"),
                    format!("text size {low} please"),
                    format!("change text size to {low}"),
                ],
                goal: vec![("set.textsize".into(), low)],
                solution: vec![press("Display"), press(size)],
                ..base
            }
        }
        17 => Make {
            app: "Files",
            kind: "file-trash",
            ways: vec![
                format!("move {file} to the trash"),
                format!("delete {file}"),
                format!("put {file} in the trash"),
                format!("throw {file} away"),
                format!("bin {file}"),
            ],
            goal: vec![(format!("file.{file}"), "trash".into())],
            solution: vec![press(file), press("Move to trash")],
            ..base
        },
        18 => Make {
            app: "Files",
            kind: "file-select",
            ways: vec![
                format!("find {file} in my downloads"),
                format!("open {file}"),
            ],
            goal: vec![("ui.open".into(), file.into())],
            solution: vec![press(file)],
            ..base
        },
        19 => {
            let site = *dice.of(SITES);
            Make {
                app: "Browser",
                kind: "site",
                ways: vec![
                    format!("go to {site}"),
                    format!("open {site}"),
                    format!("take me to {site}"),
                    format!("visit {site}"),
                ],
                goal: vec![("web.url".into(), format!("~{site}"))],
                solution: vec![
                    press("Search or enter address"),
                    typed(site),
                    ("keys", "enter".into()),
                ],
                ..base
            }
        }
        20 => {
            let topic = *dice.of(TOPICS);
            let word = topic.split(' ').next_back().unwrap_or(topic);
            Make {
                app: "Browser",
                kind: "search",
                ways: vec![
                    format!("search the web for {topic}"),
                    format!("look up {topic}"),
                    format!("google {topic}"),
                    format!("search for {topic} online"),
                ],
                goal: vec![("web.url".into(), format!("~{word}"))],
                solution: vec![
                    press("Search or enter address"),
                    typed(topic),
                    ("keys", "enter".into()),
                ],
                ..base
            }
        }
        21 => {
            let (a, b) = (dice.below(90) + 10, dice.below(9) + 1);
            let (word, sign, sum) = *dice.of(&[
                ("plus", '+', a + b),
                ("minus", '-', a - b),
                ("times", '×', a * b),
            ]);
            let mut solution: Vec<_> = a
                .to_string()
                .chars()
                .map(|c| press(c.to_string()))
                .collect();
            solution.extend([press(sign.to_string()), press(b.to_string()), press("=")]);
            Make {
                app: "Calculator",
                kind: "sum",
                ways: vec![
                    format!("what is {a} {word} {b}"),
                    format!("calculate {a} {word} {b}"),
                    format!("work out {a} {word} {b}"),
                ],
                goal: vec![("ui.calc".into(), sum.to_string())],
                solution,
                ..base
            }
        }
        22 => Make {
            app: "Contacts",
            kind: "contact-open",
            ways: vec![
                format!("open {person}'s card"),
                format!("show me {person} in my contacts"),
                format!("open the contact {person}"),
                format!("find {person} in contacts"),
            ],
            goal: vec![("ui.query".into(), "".into())],
            solution: vec![press("Search contacts"), typed(person), press(person)],
            ..base
        }
        .opens(person),
        23 => Make {
            app: "Contacts",
            kind: "contact-delete",
            ways: vec![
                format!("delete {person} from my contacts"),
                format!("remove {near} from my contacts"),
                format!("delete the contact {person}"),
            ],
            goal: vec![(format!("contact.{person}"), "deleted".into())],
            confirms: true,
            solution: vec![
                press("Search contacts"),
                typed(person),
                press(person),
                press("Delete contact"),
            ],
            ..base
        },
        24 => Make {
            app: "Contacts",
            kind: "contact-ask",
            ways: vec![
                format!("what is {person}'s phone number"),
                format!("what's {near}'s number"),
                format!("tell me {person}'s number"),
            ],
            answer: Some(desk.data[&format!("contact.{person}.phone")].clone()),
            solution: vec![press("Search contacts"), typed(person), press(person)],
            ..base
        },
        25 => {
            let (bill, line) = *dice.of(&[
                ("electricity", "Electricity 42.10 due"),
                ("internet", "Internet 39.99 due"),
            ]);
            Make {
                app: "Wallet",
                kind: "bill-pay",
                ways: vec![
                    format!("pay the {bill} bill"),
                    format!("pay my {bill}"),
                    format!("settle the {bill} bill"),
                ],
                goal: vec![(format!("bill.{bill}"), "paid".into())],
                confirms: true,
                solution: vec![press(line), press("Pay now")],
                ..base
            }
        }
        26 => Make {
            app: "Calendar",
            kind: "visit-ask",
            ways: vec![
                format!("what time is the {visited} tomorrow"),
                format!("what time's my {visited} appointment tomorrow"),
                format!("when is tomorrow's {visited}"),
                format!("when's the {visited} tomorrow?"),
            ],
            answer: Some(desk.data[&format!("appt.{visit}")].clone()),
            solution: vec![press("Tomorrow")],
            ..base
        },
        27 => {
            let body = &desk.data[&format!("note.{note}")];
            Make {
                app: "Notes",
                kind: "note-ask",
                ways: vec![
                    format!("what's on my {note} note"),
                    format!("what did I put on the {note} note"),
                    format!("read me the {note} note"),
                    format!("what does my {note} note say"),
                ],
                answer: body.lines().next().map(str::to_string),
                solution: vec![press(note)],
                ..base
            }
        }
        28 => {
            let new = *dice.of(NEWCOMERS);
            let number = format!("555 0{}", 200 + dice.below(700));
            let key = format!("contact.{new}");
            Make {
                app: "Contacts",
                kind: "contact-new",
                ways: vec![
                    format!("add a contact for {new} with number {number}"),
                    format!("new contact {new}, number {number}"),
                    format!("add {new} to my contacts with number {number}"),
                    format!("create a contact for {new} with number {number}"),
                ],
                goal: vec![
                    (format!("{key}.phone"), number.clone()),
                    (format!("{key}.email"), String::new()),
                ],
                solution: vec![
                    press("New contact"),
                    press("Name"),
                    typed(new),
                    press("Phone"),
                    typed(number),
                    press("Save"),
                ],
                ..base
            }
        }
        _ => {
            let two = dice.some(&["Wi-Fi", "Bluetooth", "Notifications"], 2);
            let key = |name: &str| format!("set.{}", name.to_lowercase().replace('-', ""));
            let on = ["on", "off"][dice.below(2)];
            let (a, b) = (two[0].to_lowercase(), two[1].to_lowercase());
            Make {
                app: "Settings",
                kind: "switch-both",
                ways: vec![
                    format!("turn {on} {a} and {b}"),
                    format!("turn {a} and {b} {on}"),
                    format!("turn {on} both {a} and {b}"),
                    format!("turn {on} {a}, then turn {on} {b}"),
                ],
                solution: two
                    .iter()
                    .filter(|name| desk.data[&key(name)] != on)
                    .map(|name| press(*name))
                    .collect(),
                goal: two.iter().map(|name| (key(name), on.into())).collect(),
                ..base
            }
        }
    }
}

impl Make {
    /// The goal is this person's card, however they were found.
    fn opens(mut self, person: &str) -> Make {
        self.goal = vec![
            ("ui.view".into(), "contact".into()),
            ("ui.open".into(), person.into()),
        ];
        self
    }
}

/// `count` tasks from `seed`. Half begin in another application.
pub fn tasks(seed: u64, count: usize) -> Vec<Task> {
    let mut dice = Dice(seed);
    (0..count)
        .map(|n| {
            let desk = desk(&mut dice);
            let made = make(&mut dice, &desk);
            let request = dice.of(&made.ways).clone();
            let away = [
                "Mail",
                "Notes",
                "Reminders",
                "Settings",
                "Files",
                "Browser",
                "Contacts",
            ];
            let mut app = made.app;
            let mut solution = made.solution;
            if dice.below(2) == 0 {
                app = dice.of(&away);
            }
            if app != made.app {
                solution.insert(0, ("open", made.app.into()));
            }
            let (mut goal, mut answer): (BTreeMap<_, _>, _) =
                (made.goal.into_iter().collect(), made.answer);
            // Away from a calculator the sum is only wanted said.
            if made.kind == "sum" && app != made.app {
                answer = goal.remove("ui.calc");
            }
            Task {
                id: format!("{}-{n}", made.kind),
                app: app.into(),
                lang: "en".into(),
                request,
                quiet: false,
                goal,
                confirms: made.confirms,
                answer,
                refusal: false,
                solution: (solution.into_iter())
                    .map(|(verb, object)| (verb.to_string(), object))
                    .collect(),
                data: desk.data,
            }
        })
        .collect()
}
