//! Commands with the verb first, said in Spanish and in Polish.

use super::desk::{buttons, control, here, idle, Desk};
use super::*;

const APPS: &[&str] = &["Calculator", "Calendar", "Mail", "Notes", "Safari"];

fn front(app: &str) -> Desk {
    Desk::new(app, Vec::new()).only(APPS)
}

/// The text with every accent in pieces, as file names spell it.
fn apart(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let (base, mark) = match c {
            'á' => ('a', '\u{301}'),
            'é' => ('e', '\u{301}'),
            'í' => ('i', '\u{301}'),
            'ó' => ('o', '\u{301}'),
            'ú' => ('u', '\u{301}'),
            'ñ' => ('n', '\u{303}'),
            'ą' => ('a', '\u{328}'),
            'ę' => ('e', '\u{328}'),
            'ć' => ('c', '\u{301}'),
            'ń' => ('n', '\u{301}'),
            'ś' => ('s', '\u{301}'),
            'ź' => ('z', '\u{301}'),
            'ż' => ('z', '\u{307}'),
            c => {
                out.push(c);
                continue;
            }
        };
        out.push(base);
        out.push(mark);
    }
    out
}

/// Each command, as typed and with its accents in pieces.
fn both(desk: &mut Desk, rows: &[(&str, &str)]) {
    let apart: Vec<(String, &str)> = rows.iter().map(|(s, e)| (apart(s), *e)).collect();
    let mut all = rows.to_vec();
    all.extend(
        apart
            .iter()
            .filter(|(s, _)| !rows.iter().any(|(r, _)| r == s))
            .map(|(s, e)| (s.as_str(), *e)),
    );
    desk.check(&all);
}

/// A scroll that goes further than one, and the same again after one.
fn further(desk: &mut Desk, far: &str, again: &[&str], down: &str) {
    desk.fresh();
    let got = desk.say(far);
    let lines: i32 = got
        .strip_prefix("scroll ")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{far:?} gave {got:?}"));
    assert!(lines.abs() > 5, "{far:?} is further than once, got {got}");
    for more in again {
        desk.fresh();
        desk.say(down);
        assert_eq!(desk.say(more), "scroll -5", "{more}");
    }
}

#[test]
fn a_command_in_spanish_is_the_command() {
    let mut desk = front("Safari");
    both(
        &mut desk,
        &[
            ("baja", "scroll -5"),
            ("Baja un poco.", "scroll -5"),
            ("sube", "scroll 5"),
            ("desplázate hacia abajo", "scroll -5"),
            ("nueva pestaña", "@newtab"),
            ("abre una pestaña nueva", "@newtab"),
            ("cierra la pestaña", "@closetab"),
            ("siguiente pestaña", "@nexttab"),
            ("pestaña anterior", "@prevtab"),
            ("nueva ventana", "@newwindow"),
            ("cierra la ventana", "@closewindow"),
            ("atrás", "@back"),
            ("adelante", "@forward"),
            ("recarga la página", "@reload"),
            ("deshaz", "@undo"),
            ("rehacer", "@redo"),
            ("copia", "@copy"),
            ("pega", "@paste"),
            ("corta", "@cut"),
            ("selecciona todo", "@selectall"),
            ("guarda", "@save"),
            ("imprime", "@print"),
            ("acerca", "@zoomin"),
            ("aleja", "@zoomout"),
            ("tamaño real", "@zoomreset"),
            ("busca", "@find"),
            ("busca en esta página", "@find"),
            ("encuentra factura", "@find, type factura"),
            ("busca factura en esta página", "@find, type factura"),
            ("busca en esta página factura", "@find, type factura"),
            ("cierra Safari", "@quit"),
            ("sal de Safari", "@quit"),
            ("cierra el navegador", "@quit"),
            ("cierra la app", "@quit"),
            ("para", "-"),
            ("¡Detente!", "-"),
            ("cancela", "-"),
            ("Por favor, espera.", "-"),
        ],
    );
    further(&mut desk, "baja mucho", &["más", "otra vez"], "baja");
    Desk::new("Mail", buttons(&["Enviar"]))
        .check(&[("dónde está el botón de enviar", "point Enviar")]);
}

#[test]
fn a_key_by_its_spanish_name() {
    front("studio").check(&[
        ("presiona Intro", "keys enter"),
        ("pulsa la tecla Intro", "keys enter"),
        ("presiona Enter", "keys enter"),
        ("pulsa la tecla Escape", "keys escape"),
        ("presiona espacio", "keys space"),
        ("pulsa tabulador", "keys tab"),
        ("presiona borrar", "keys delete"),
        ("pulsa flecha abajo", "keys down"),
        ("presiona cmd+t", "keys cmd+t"),
        ("pulsa 7", "keys 7"),
    ]);
}

#[test]
fn opening_said_in_spanish_with_words_around_it() {
    front("studio").check(&[
        ("abre Notas", "open notes"),
        ("Abre la app de Notas.", "open notes"),
        ("abre el navegador", "open safari"),
        ("Por favor, abre Safari", "open safari"),
        ("abre Safari por favor", "open safari"),
        ("¿Puedes abrir Safari?", "open safari"),
        ("oye, quiero abrir Safari ya", "open safari"),
        ("abre mi correo", "open mail"),
        // A note is where notes are kept.
        ("abre la nota de la compra", "open notes"),
        ("ve a Safari", "open safari"),
        ("cambia a Mail", "open mail"),
        ("inicia Calculadora", "open calculator"),
    ]);
}

#[test]
fn applications_open_and_quit_by_their_spanish_names() {
    front("studio").check(&[
        ("abre Notas", "open notes"),
        ("Por favor, abre la calculadora.", "open calculator"),
        ("abre el navegador", "open safari"),
        ("cierra Notas", &here("open notes; then @quit")),
    ]);
    front("Notes").check(&[("sal de Notas", "@quit")]);
}

/// Whether a line opens or quits an application.
fn launches(got: &str) -> bool {
    got.starts_with("open ") && !got.starts_with("open http") || got.contains(&here("@quit"))
}

#[test]
fn what_names_no_application_opens_none_in_spanish() {
    let mut desk = front("Safari");
    let mut wrong = Vec::new();
    for request in [
        "abre este correo",
        "abre la carpeta Descargas",
        "abre el archivo de ayer",
        "abre youtube en Safari",
        "cierra el correo de Ana",
        "cierra este aviso",
        "ve a la siguiente página",
        "sal de pantalla completa",
    ] {
        desk.fresh();
        let got = desk.say(request);
        if launches(&got) {
            wrong.push(format!("{request:?}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Requests whose text is for a model to write, or names a field that is not
/// there: nothing is typed.
fn types_nothing(requests: &[&str]) {
    let mut desk = front("studio");
    let mut wrong = Vec::new();
    for request in requests {
        desk.fresh();
        let got = desk.say(request);
        if got.starts_with("type ") || got.contains(" type ") {
            wrong.push(format!("{request:?}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn spanish_text_to_type_keeps_its_letters() {
    front("studio").check(&[
        ("escribe Hola Mundo", "type Hola Mundo"),
        (
            "Escribe ¿Cómo estás? por favor",
            "type ¿Cómo estás? por favor",
        ),
    ]);
    types_nothing(&[
        "escribe en la barra de direcciones",
        "escribe un correo a Ana",
        "escribe la respuesta",
        "escribe algo gracioso",
        "escribe unas líneas para Ana",
        "escribe que llego tarde",
        "escribe otro párrafo",
        "escribe hola en el campo de notas",
        "busca en el cuadro de búsqueda",
    ]);
}

#[test]
fn an_address_and_a_search_on_a_site_in_spanish() {
    let mut desk = front("studio");
    for (request, expected) in [
        ("abre amazon.com", "amazon.com"),
        ("ve a youtube.com", "youtube.com"),
        (
            "busca gatos en YouTube",
            "youtube.com/results?search_query=gatos",
        ),
        (
            "busca en Google recetas de pan",
            "google.com/search?q=recetas",
        ),
        ("busca recetas de pan en internet", "?q=recetas"),
    ] {
        desk.fresh();
        let got = desk.say(request);
        assert!(got.contains(expected), "{request:?}: {got}");
    }
    // The page's own search box, when it has one.
    let search = control(1, Role::Field, "Buscar");
    let mut page = Desk::new("Safari", vec![search]);
    for query in ["tazas de café", "sal y pimienta"] {
        page.fresh();
        assert_eq!(
            page.say(&format!("busca {query}")),
            format!("reach Buscar, type {query}, keys enter")
        );
    }
}

#[test]
fn two_spanish_requests_in_one_are_both_done() {
    front("studio").check(&[
        ("abre Safari y Notas", "open safari / open notes"),
        ("abre Notas, escribe hola", "open notes / type hola"),
        ("escribe hola y pulsa intro", "type hola / keys enter"),
        ("escribe hola, pulsa intro", "type hola / keys enter"),
        ("pulsa 7 y 8", "keys 7, keys 8"),
    ]);
    front("Safari").check(&[
        ("cierra Safari y abre Notas", "@quit / open notes"),
        // Only a browser or a folder window has a page to reload.
        ("baja y recarga", "scroll -5 / @reload"),
    ]);
    let mut desk = front("studio");
    for (request, first) in [
        ("abre Safari y busca gatos", "open safari"),
        ("abre la calculadora y suma 2 y 2", "open calculator"),
    ] {
        desk.fresh();
        let got = desk.say(request);
        assert!(
            got.starts_with(&format!("{first} / ")),
            "{request:?}: {got}"
        );
    }
    for request in [
        "busca gatos y abre el primero",
        "busca gatos en YouTube y luego abre el primero",
    ] {
        assert_eq!(split(request).len(), 2, "{request}");
    }
}

/// Requests that only look like commands: nothing is done for them.
fn nothing(requests: &[&str]) {
    let rows: Vec<(&str, &str)> = requests.iter().map(|r| (*r, "-")).collect();
    front("studio").check(&rows);
}

#[test]
fn spanish_that_only_looks_like_a_command_does_nothing() {
    nothing(&[
        "para mañana",
        "para qué sirve esto",
        "baja el volumen",
        "sube el brillo",
        "copia el enlace",
        "guarda como PDF",
        "abre",
        "cierra",
        "más tarde",
        "espera el correo de Ana",
        "pega la imagen aquí abajo",
        "Acerca de Safari",
        "inicia sesión",
        "Cierra sesión.",
        "cierra la sesión de Ana",
        "cierra todo",
        "cierra todas las pestañas",
    ]);
}

const ENGLISH: &[&str] = &[
    "open Safari",
    "Open Safari please",
    "scroll down",
    "close the tab",
    "search for red shoes",
    "type hello world",
    "press 7",
    "go back",
    "find invoice on this page",
    "show me the weather",
    "quit calculator",
    "Could you open Mail, please?",
    "type hello and press enter",
];

#[test]
fn english_is_read_as_english() {
    for request in ENGLISH {
        for part in split(request) {
            assert!(
                lang::read(&part).is_none_or(|r| r.lang == 0),
                "{request:?} was read as another language"
            );
        }
    }
}

#[test]
fn no_phrase_of_a_language_means_two_things() {
    let mut wrong = Vec::new();
    let mut language = "";
    let mut seen = std::collections::HashMap::new();
    for line in include_str!("words.txt").lines() {
        if line.starts_with('[') {
            language = line;
            seen.clear();
            continue;
        }
        let Some((key, phrases)) = line.split_once(" = ") else {
            continue;
        };
        if !key.starts_with("t.") {
            continue;
        }
        for phrase in phrases.split(" | ") {
            if let Some(other) = seen.insert(phrase, key) {
                wrong.push(format!("{language} {phrase:?}: {other} and {key}"));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn a_command_in_polish_is_the_command() {
    let mut desk = front("Safari");
    both(
        &mut desk,
        &[
            ("przewiń w dół", "scroll -5"),
            ("Przewiń trochę w dół.", "scroll -5"),
            ("przewiń do góry", "scroll 5"),
            ("niżej", "scroll -5"),
            ("otwórz nową kartę", "@newtab"),
            ("nowa karta", "@newtab"),
            ("zamknij kartę", "@closetab"),
            ("zamknij tę zakładkę", "@closetab"),
            ("następna karta", "@nexttab"),
            ("przejdź do poprzedniej karty", "@prevtab"),
            ("nowe okno", "@newwindow"),
            ("zamknij okno", "@closewindow"),
            ("wstecz", "@back"),
            ("wróć", "@back"),
            ("cofnij się", "@back"),
            ("do przodu", "@forward"),
            ("odśwież stronę", "@reload"),
            ("cofnij", "@undo"),
            ("przywróć", "@redo"),
            ("skopiuj to", "@copy"),
            ("wklej", "@paste"),
            ("wytnij", "@cut"),
            ("zaznacz wszystko", "@selectall"),
            ("zapisz", "@save"),
            ("wydrukuj", "@print"),
            ("powiększ", "@zoomin"),
            ("pomniejsz", "@zoomout"),
            ("rzeczywisty rozmiar", "@zoomreset"),
            ("znajdź fakturę", "@find, type fakturę"),
            ("wyszukaj fakturę na tej stronie", "@find, type fakturę"),
            ("zamknij Safari", "@quit"),
            ("wyjdź z Safari", "@quit"),
            ("zamknij aplikację", "@quit"),
            ("Proszę, przewiń w dół", "scroll -5"),
            ("przestań", "-"),
            ("anuluj", "-"),
        ],
    );
    further(
        &mut desk,
        "przewiń na sam dół",
        &["jeszcze raz", "więcej"],
        "przewiń w dół",
    );
    further(&mut desk, "przewiń na górę", &[], "");
    Desk::new("Mail", buttons(&["Wyślij"]))
        .check(&[("gdzie jest przycisk Wyślij", "point Wyślij")]);
}

#[test]
fn polish_typed_without_its_letters() {
    front("Safari").check(&[
        ("przewin w dol", "scroll -5"),
        ("otworz nowa karte", "@newtab"),
        ("wroc", "@back"),
        ("odswiez", "@reload"),
        ("nacisnij spacje", "keys space"),
    ]);
}

#[test]
fn a_key_by_its_polish_name() {
    front("studio").check(&[
        ("naciśnij Enter", "keys enter"),
        ("wciśnij klawisz Escape", "keys escape"),
        ("naciśnij spację", "keys space"),
        ("naciśnij strzałkę w dół", "keys down"),
        ("naciśnij cmd+t", "keys cmd+t"),
        ("naciśnij 7", "keys 7"),
    ]);
}

#[test]
fn applications_open_and_quit_in_any_form_of_their_polish_names() {
    let notes = here("open notes; then @quit");
    front("studio").check(&[
        ("otwórz Safari", "open safari"),
        ("Otwórz safari.", "open safari"),
        ("otworz safari", "open safari"),
        ("Proszę, otwórz aplikację Notatki", "open notes"),
        ("czy możesz otworzyć pocztę?", "open mail"),
        ("uruchom mi Kalkulator, proszę", "open calculator"),
        ("przejdź do kalendarza", "open calendar"),
        ("włącz Kalkulator", "open calculator"),
        ("zamknij Notatki", &notes),
        ("wyjdź z notatek", &notes),
        ("otwórz Safari i Notatki", "open safari / open notes"),
        (
            "otwórz Kalkulator i zamknij Notatki",
            &format!("open calculator / {notes}"),
        ),
    ]);
}

#[test]
fn opening_goes_on_with_what_else_was_asked_in_polish() {
    let mut desk = front("studio");
    for request in [
        "otwórz Safari i wyszukaj koty",
        "otwórz Safari, a potem wyszukaj koty",
        "Otwórz Safari, wyszukaj koty",
    ] {
        desk.fresh();
        let got = desk.say(request);
        assert!(
            got.starts_with("open safari / ") && got.contains("koty"),
            "{request:?}: {got}"
        );
    }
}

#[test]
fn what_names_no_application_opens_none_in_polish() {
    let mut desk = front("Safari");
    let mut wrong = Vec::new();
    for request in [
        "otwórz folder Pobrane",
        "otwórz pierwszy link",
        "otwórz ostatnią wiadomość",
        "zamknij to okienko",
        "zamknij wiadomość",
        "zamknij wszystko",
        "zakończ rozmowę",
        "włącz powiadomienia",
        "włącz bluetooth",
        "nie otwieraj Safari",
    ] {
        desk.fresh();
        let got = desk.say(request);
        if !idle(&got) {
            wrong.push(format!("{request:?}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn polish_text_to_type_keeps_its_letters() {
    front("studio").check(&[
        ("wpisz Cześć, Aniu!", "type Cześć, Aniu!"),
        ("wpisz Dzień dobry", "type Dzień dobry"),
    ]);
    types_nothing(&[
        "wpisz w pasku adresu",
        "wpisz moje imię",
        "wpisz hasło",
        "wpisz koty w pole wyszukiwania",
        "napisz wiadomość do Ani",
    ]);
}

#[test]
fn an_address_and_a_search_in_polish() {
    let mut desk = front("studio");
    for (request, expected) in [
        ("otwórz stronę youtube.com", "youtube.com"),
        ("wejdź na amazon.com", "amazon.com"),
        (
            "wyszukaj koty na YouTube",
            "youtube.com/results?search_query=koty",
        ),
        (
            "wyszukaj w Google przepis na chleb",
            "google.com/search?q=przepis",
        ),
        ("wyszukaj sól i pieprz", "pieprz"),
    ] {
        desk.fresh();
        let got = desk.say(request);
        assert!(
            got.contains(expected) && !got.contains(" / "),
            "{request:?}: {got}"
        );
    }
}

#[test]
fn polish_that_only_looks_like_a_command_does_nothing() {
    nothing(&[
        "dalej",
        "dodaj kartę",
        "zapisz jako PDF",
        "skopiuj link",
        "powiększ okno",
        "cofnij wysłanie",
        "otwórz",
        "wklej obraz pod spodem",
    ]);
    front("studio").check(&[("wpisz cześć i naciśnij Enter", "type cześć / keys enter")]);
    assert_eq!(split("wyszukaj koty i otwórz pierwszy wynik").len(), 2);
}

#[test]
fn english_and_spanish_are_not_read_as_polish() {
    let spanish = [
        "baja",
        "nueva pestaña",
        "cierra Safari",
        "abre Safari",
        "escribe hola",
        "pulsa 7",
    ];
    for request in ENGLISH.iter().copied().chain(spanish) {
        for part in split(request) {
            assert!(
                lang::read(&part).is_none_or(|r| r.lang != 4),
                "{request:?} was read as Polish"
            );
        }
    }
}
