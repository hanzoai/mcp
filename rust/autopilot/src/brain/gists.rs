//! What the common controls of everyday applications do. A control's name often
//! shares no word with the request: a change of screen resolution is behind
//! "Displays". The gist helps only to rank controls and to tell a model about
//! them; the name stays what every rule and check sees.

use super::lang::plain;

/// Applications by a word their name begins with, then a control's folded name
/// and what it does.
const GISTS: &[(&[&str], &[(&str, &str)])] = &[
    (
        &["finder", "files", "nautilus", "explorer", "dolphin", "thunar"],
        &[
            ("back", "the folder seen before this one"),
            ("forward", "the folder left by going back"),
            ("icon view", "files as large pictures, thumbnails"),
            ("grid view", "files as large pictures, thumbnails"),
            ("list view", "files in rows with size, date and kind, to sort"),
            ("column view", "folders side by side, one inside another"),
            ("gallery view", "a large preview of each file, for photos"),
            ("group", "files in sections by kind, date or size"),
            ("sort", "order files by name, size, date or type"),
            ("share", "send the chosen files to someone, airdrop, mail"),
            ("edit tags", "colour labels on the chosen files"),
            ("action", "rename, duplicate, compress, info or bin the chosen files"),
            ("main menu", "preferences, keyboard shortcuts, about"),
            ("view options", "zoom, sort and hidden files"),
            ("details", "information and preview of the chosen file"),
        ],
    ),
    (
        &["notes", "onenote"],
        &[
            ("new note", "a blank page to write on, jot down"),
            ("add folder", "a new group for notes"),
            ("toggle sidebar", "show or hide the folders"),
            ("view options", "list or gallery, order of the notes"),
            ("format", "title, heading, bold, italic, bullets, numbering"),
            ("checklist", "things to tick off, to-do, shopping list"),
            ("table", "rows and columns"),
            ("media", "attach a photo, picture, video, file, scan or recording"),
            ("markup", "draw, sketch, handwriting, pen, highlighter"),
            ("share", "send the note or write it together with others"),
            ("more", "lock, pin, move, print, export or delete the note"),
        ],
    ),
    (
        &["system settings", "system preferences", "settings", "gnome-control-center"],
        &[
            ("wi-fi", "wireless networks, internet, hotspot, network password"),
            ("bluetooth", "pair wireless headphones, keyboard, mouse, speaker"),
            ("network", "internet, ethernet, proxy, dns, ip address, firewall"),
            ("network & internet", "wireless, ethernet, proxy, dns, ip address, hotspot"),
            ("vpn", "private network, tunnel"),
            ("battery", "charge, power saving, low power"),
            ("power", "battery, sleep, suspend, power saving, blank the screen"),
            ("power & battery", "charge, sleep, power saving"),
            ("general", "about, software update, storage, start at login, date, time"),
            ("about", "device name, memory, processor, version"),
            ("system", "update, about, storage, date, time, users"),
            ("accessibility", "zoom, captions, contrast, screen reader, pointer size, larger text"),
            ("appearance", "dark or light mode, accent colour, theme, wallpaper"),
            ("personalisation", "dark or light mode, colours, wallpaper, themes"),
            ("personalization", "dark or light mode, colours, wallpaper, themes"),
            ("desktop & dock", "size and place of the dock, widgets, stage manager"),
            ("multitasking", "hot corner, active edges, workspaces"),
            ("displays", "screen resolution, brightness, external monitor, scale, night light"),
            ("display", "screen resolution, brightness, external monitor, scale, night light"),
            ("sound", "volume, speaker, microphone, output, input, alert"),
            ("notifications", "alerts, banners, do not disturb"),
            ("focus", "do not disturb, silence alerts"),
            ("keyboard", "typing, shortcuts, layout, input language, key repeat"),
            ("mouse & touchpad", "pointer speed, scrolling direction, tap to click"),
            ("trackpad", "pointer speed, scrolling direction, tap to click"),
            ("printers", "print, scanner, add a printer"),
            ("printers & scanners", "print, scan, add a printer"),
            ("privacy & security", "camera, microphone, location, permissions, screen lock"),
            ("users & groups", "accounts, add a person, password, automatic login"),
            ("users", "accounts, add a person, password, automatic login"),
            ("accounts", "sign-in, email, family, add a person"),
            ("menu bar", "clock and icons at the top of the screen"),
            ("apps", "installed programs, default programs, uninstall"),
            ("applications", "permissions and default programs"),
            ("time & language", "date, clock, region, keyboard language"),
        ],
    ),
    (
        &["calendar", "gnome-calendar", "outlook"],
        &[
            ("add event", "a new meeting, appointment, reminder; schedule something"),
            ("new event", "a new meeting, appointment, reminder; schedule something"),
            ("new meeting", "invite people, schedule a call"),
            ("inbox", "invitations to accept or decline"),
            ("calendars", "which calendars are shown, accounts, colours"),
            ("day", "one date hour by hour"),
            ("week", "seven days"),
            ("month", "the whole month"),
            ("year", "twelve months, a date far away"),
            ("today", "back to the present date"),
        ],
    ),
    (
        &["freeform", "whiteboard"],
        &[
            ("new board", "a blank canvas"),
            ("new folder", "a group for boards"),
            ("drawing tools", "draw, sketch, pen, marker, eraser"),
            ("insert text box", "words, a label or heading on the board"),
            ("insert shape", "rectangle, circle, arrow, line, diagram"),
            ("insert sticky note", "a coloured note, idea"),
            ("insert table", "rows and columns"),
            ("insert media", "a photo, picture, video, file, link or scan"),
            ("content hub", "a list of what is on the board"),
            ("share board", "invite people, send or export it"),
        ],
    ),
];

/// What the control called `name` does in `app`, where that is known.
pub(super) fn gist(app: &str, name: &str) -> Option<&'static str> {
    let app = plain(app);
    // A reverse-DNS name ends in the application's own.
    let short = app.rsplit('.').next().unwrap_or(&app);
    let controls = GISTS
        .iter()
        .find(|(apps, _)| {
            apps.iter()
                .any(|a| app.starts_with(a) || short.starts_with(a))
        })
        .map(|(_, controls)| controls)?;
    // Some write "Wi-Fi" with a hyphen that does not break.
    let name = plain(name).replace('\u{2011}', "-");
    controls.iter().find(|(n, _)| *n == name).map(|(_, g)| *g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_is_known_by_its_application_and_name() {
        assert!(gist("System Settings", "Displays").is_some_and(|g| g.contains("resolution")));
        assert!(gist("org.gnome.Settings", "Wi\u{2011}Fi").is_some());
        assert!(gist("Calendar", "Add Event").is_some_and(|g| g.contains("meeting")));
        assert_eq!(gist("Firefox", "Displays"), None);
        assert_eq!(gist("Notes", "Displays"), None);
    }

    #[test]
    fn names_are_written_as_they_are_compared() {
        for (apps, controls) in GISTS {
            for name in apps.iter().chain(controls.iter().map(|(n, _)| n)) {
                assert_eq!(*name, plain(name));
            }
            let mut names: Vec<_> = controls.iter().map(|(n, _)| n).collect();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), controls.len());
        }
    }
}
