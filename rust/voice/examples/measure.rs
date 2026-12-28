//! Measures voice from audio files, never a microphone or a speaker.
//!
//! measure <models> <dir> make          writes the test speech under <dir>
//! measure <models> <dir> hear <lang> <tune|held>   words wrong and timing
//! measure <models> <dir> wake          recall and false wakes
//! measure <models> <dir> idle          processor time while waiting
//! measure <models> <dir> echo          does it hear itself, is "stop" heard

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use hanzo_voice::{
    hear::Ear,
    mel::resample,
    say::{sentences, Manner, Mouth},
    session::{Core, Effect, Event},
    turn::{Turn, Turns, FRAME},
    vad::Vad,
    wake::Wake,
    Language,
};

const RATE: usize = 16_000;

/// Requests, one set to look at while building and one kept aside.
fn script(language: Language, held: bool) -> [&'static str; 10] {
    match (language, held) {
        (Language::En, false) => [
            "Open the calendar and show me next week.",
            "Close this window.",
            "Search for flights to Lisbon.",
            "Scroll down to the bottom of the page.",
            "Turn the volume all the way down.",
            "Send the report to Maria.",
            "Find the invoice from last month.",
            "Switch to the terminal and run the tests.",
            "Make the text bigger.",
            "What is on my screen right now?",
        ],
        (Language::En, true) => [
            "Create a new folder for the holiday photos.",
            "Reply that I will be ten minutes late.",
            "Show the downloads from yesterday.",
            "Mute the microphone during the meeting.",
            "Take a picture of the whole screen.",
            "Move the browser to the left half.",
            "Rename this file to budget draft.",
            "Read me the first paragraph.",
            "Start a timer for twenty minutes.",
            "Go back to the previous page.",
        ],
        (Language::Fr, false) => [
            "Ouvre le calendrier et montre la semaine prochaine.",
            "Ferme cette fenêtre.",
            "Cherche des vols pour Lisbonne.",
            "Fais défiler jusqu'en bas de la page.",
            "Baisse complètement le volume.",
            "Envoie le rapport à Marie.",
            "Trouve la facture du mois dernier.",
            "Passe au terminal et lance les tests.",
            "Agrandis le texte.",
            "Qu'est-ce qu'il y a sur mon écran ?",
        ],
        (Language::Fr, true) => [
            "Crée un nouveau dossier pour les photos de vacances.",
            "Réponds que j'aurai dix minutes de retard.",
            "Montre les téléchargements d'hier.",
            "Coupe le micro pendant la réunion.",
            "Prends une capture de tout l'écran.",
            "Déplace le navigateur sur la moitié gauche.",
            "Renomme ce fichier en brouillon du budget.",
            "Lis-moi le premier paragraphe.",
            "Lance un minuteur de vingt minutes.",
            "Retourne à la page précédente.",
        ],
        (Language::Es, false) => [
            "Abre el calendario y enseña la próxima semana.",
            "Cierra esta ventana.",
            "Busca vuelos a Lisboa.",
            "Baja hasta el final de la página.",
            "Baja el volumen del todo.",
            "Envía el informe a María.",
            "Encuentra la factura del mes pasado.",
            "Cambia a la terminal y ejecuta las pruebas.",
            "Haz el texto más grande.",
            "¿Qué hay ahora mismo en mi pantalla?",
        ],
        (Language::Es, true) => [
            "Crea una carpeta nueva para las fotos de las vacaciones.",
            "Responde que llegaré diez minutos tarde.",
            "Muestra las descargas de ayer.",
            "Silencia el micrófono durante la reunión.",
            "Haz una captura de toda la pantalla.",
            "Mueve el navegador a la mitad izquierda.",
            "Cambia el nombre de este archivo a borrador del presupuesto.",
            "Léeme el primer párrafo.",
            "Pon un temporizador de veinte minutos.",
            "Vuelve a la página anterior.",
        ],
        (Language::Pl, false) => [
            "Otwórz kalendarz i pokaż przyszły tydzień.",
            "Zamknij to okno.",
            "Wyszukaj loty do Lizbony.",
            "Przewiń na sam dół strony.",
            "Ścisz głośność do zera.",
            "Wyślij raport do Marii.",
            "Znajdź fakturę z zeszłego miesiąca.",
            "Przejdź do terminala i uruchom testy.",
            "Powiększ tekst.",
            "Co jest teraz na moim ekranie?",
        ],
        (Language::Pl, true) => [
            "Utwórz nowy folder na zdjęcia z wakacji.",
            "Odpisz, że spóźnię się dziesięć minut.",
            "Pokaż wczorajsze pobrane pliki.",
            "Wycisz mikrofon podczas spotkania.",
            "Zrób zrzut całego ekranu.",
            "Przesuń przeglądarkę na lewą połowę.",
            "Zmień nazwę tego pliku na szkic budżetu.",
            "Przeczytaj mi pierwszy akapit.",
            "Ustaw minutnik na dwadzieścia minut.",
            "Wróć do poprzedniej strony.",
        ],
        (Language::Ko, false) => [
            "캘린더를 열고 다음 주를 보여 줘.",
            "이 창을 닫아 줘.",
            "리스본행 항공편을 검색해 줘.",
            "페이지 맨 아래로 내려 줘.",
            "소리를 완전히 줄여 줘.",
            "마리아에게 보고서를 보내 줘.",
            "지난달 청구서를 찾아 줘.",
            "터미널로 바꾸고 테스트를 실행해 줘.",
            "글자를 더 크게 해 줘.",
            "지금 화면에 뭐가 있어?",
        ],
        (Language::Ko, true) => [
            "휴가 사진을 위한 새 폴더를 만들어 줘.",
            "십 분 늦는다고 답장해 줘.",
            "어제 받은 파일을 보여 줘.",
            "회의하는 동안 마이크를 꺼 줘.",
            "전체 화면을 캡처해 줘.",
            "브라우저를 왼쪽 절반으로 옮겨 줘.",
            "이 파일 이름을 예산 초안으로 바꿔 줘.",
            "첫 번째 문단을 읽어 줘.",
            "이십 분 타이머를 맞춰 줘.",
            "이전 페이지로 돌아가 줘.",
        ],
        (Language::Zh, false) => [
            "打开日历，看看下周的安排。",
            "关闭这个窗口。",
            "搜索去里斯本的航班。",
            "滚动到页面底部。",
            "把音量调到最低。",
            "把报告发给玛丽亚。",
            "找一下上个月的发票。",
            "切换到终端，运行测试。",
            "把字体调大一点。",
            "我的屏幕上现在有什么？",
        ],
        (Language::Zh, true) => [
            "新建一个文件夹放度假照片。",
            "回复说我会晚到十分钟。",
            "显示昨天下载的文件。",
            "开会的时候把麦克风静音。",
            "把整个屏幕截下来。",
            "把浏览器移到左半边。",
            "把这个文件改名为预算草稿。",
            "给我读第一段。",
            "设一个二十分钟的定时器。",
            "返回上一页。",
        ],
    }
}

/// The voices used for one set: none is in both.
fn voices(held: bool) -> std::ops::Range<usize> {
    if held {
        5..10
    } else {
        0..5
    }
}

const SPEEDS: [f32; 3] = [0.9, 1.05, 1.25];
const NOISES: [(&str, Noise); 4] = [
    ("clean", Noise::None),
    ("hiss 10dB", Noise::Hiss(10.0)),
    ("talkers 10dB", Noise::Talk(10.0)),
    ("talkers 5dB", Noise::Talk(5.0)),
];

#[derive(Clone, Copy)]
enum Noise {
    None,
    Hiss(f32),
    Talk(f32),
}

fn write(path: &Path, sound: &[f32]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    for s in sound {
        w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)?;
    }
    w.finalize()?;
    Ok(())
}

fn wav(path: &Path) -> Result<Vec<f32>> {
    let mut r = hound::WavReader::open(path).with_context(|| path.display().to_string())?;
    r.samples::<i16>()
        .map(|s| Ok(f32::from(s?) / 32768.0))
        .collect()
}

/// Without the quiet at both ends, so the last sample is where speech ends.
fn trimmed(sound: &[f32]) -> Vec<f32> {
    let loud = |w: &[f32]| w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32 > 1e-5;
    let blocks: Vec<&[f32]> = sound.chunks(160).collect();
    let first = blocks.iter().position(|w| loud(w)).unwrap_or(0);
    let last = blocks.iter().rposition(|w| loud(w)).unwrap_or(0);
    sound[first * 160..((last + 1) * 160).min(sound.len())].to_vec()
}

fn speak(mouth: &Mouth, text: &str, voice: usize, speed: f32) -> Result<Vec<f32>> {
    let speech = mouth.say(text, Manner { voice, speed })?;
    Ok(trimmed(&resample(&speech.sound, speech.rate, RATE as u32)))
}

fn power(sound: &[f32]) -> f32 {
    sound.iter().map(|v| v * v).sum::<f32>() / sound.len().max(1) as f32
}

/// Half a second before, a second and a half after, and noise over all of it:
/// hiss with three other voices talking.
fn mixed(speech: &[f32], babble: &[f32], offset: usize, kind: Noise) -> Vec<f32> {
    let mut out = vec![0.0; RATE / 2];
    out.extend_from_slice(speech);
    out.resize(out.len() + RATE * 3 / 2, 0.0);
    let mut seed = 0x1234_5678u32 ^ offset as u32;
    let noise: Vec<f32> = (0..out.len())
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let hiss = (seed as f32 / u32::MAX as f32 - 0.5) * 0.05;
            let talk: f32 = (0..3)
                .map(|k| babble[(offset + i + k * babble.len() / 3) % babble.len()])
                .sum();
            match kind {
                Noise::Hiss(_) => hiss,
                Noise::Talk(_) => talk / 3.0,
                Noise::None => hiss,
            }
        })
        .collect();
    let gain = match kind {
        Noise::Hiss(db) | Noise::Talk(db) => {
            (power(speech) / power(&noise) / 10f32.powf(db / 10.0)).sqrt()
        }
        // A quiet room is not digital zero.
        Noise::None => (1e-7 / power(&noise)).sqrt(),
    };
    out.iter().zip(&noise).map(|(s, n)| s + gain * n).collect()
}

/// Prose of our own for talk that is not the wake phrase.
const CHATTER: [&str; 16] = [
    "Hey honey, could you hand me the salt and the pepper when you get a second.",
    "He said the handsome stranger had already left before anyone could ask his name.",
    "Hey, how is it going, did you hear the news about the game last night?",
    "The hands on the clock showed half past seven when the train finally arrived.",
    "Hey Hansel, do not wander off into the woods without your sister again.",
    "We are going to have to push the meeting back because the room is taken.",
    "Hey Hannah, so what did the doctor say about your knee yesterday?",
    "Here's how you make the sauce: melt the butter and whisk in the flour.",
    "Hey, hang on, I think I left my keys on the kitchen counter.",
    "The hazard lights were flashing and the whole lane had come to a stop.",
    "Hey, Hanson's office called about the contract, can you ring them back?",
    "I hear the harbour is lovely in the spring, especially early in the morning.",
    "They handed out the programmes at the door and asked everyone to sit down.",
    "Hey, have you seen the dog? He was in the garden a minute ago.",
    "Our numbers are up this quarter, mostly thanks to the new customers in the north.",
    "Hey, hence the delay: nobody had signed the forms until this afternoon.",
];

fn make(models: &Path, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let english = Mouth::new(models, Language::En)?;
    let mut babble = Vec::new();
    for (i, line) in CHATTER.iter().enumerate().take(9) {
        babble.extend(speak(&english, line, i % 10, 1.0)?);
    }
    write(&dir.join("babble.wav"), &babble)?;
    for voice in 0..10 {
        for (i, line) in CHATTER.iter().enumerate() {
            let speed = SPEEDS[(i + voice) % 3];
            write(
                &dir.join(format!("other-{voice}-{i}.wav")),
                &speak(&english, line, voice, speed)?,
            )?;
        }
    }
    for voice in 0..10 {
        for (i, request) in script(Language::En, voice >= 5).iter().enumerate().take(4) {
            let line = format!("Hey Hanzo, {request}");
            write(
                &dir.join(format!("wake-{voice}-{i}.wav")),
                &speak(&english, &line, voice, SPEEDS[i % 3])?,
            )?;
        }
    }
    for voice in 0..10 {
        write(
            &dir.join(format!("stop-{voice}.wav")),
            &speak(&english, "Stop.", voice, 1.0)?,
        )?;
    }
    let reply = "I opened the calendar. You have three meetings next week, and the first one is on Monday morning with the design team.";
    let mut long = Vec::new();
    for sentence in sentences(reply) {
        long.extend(speak(&english, &sentence, 1, 1.0)?);
    }
    write(&dir.join("reply.wav"), &long)?;
    drop(english);
    let mut refs = String::new();
    for language in Language::ALL {
        let mouth = Mouth::new(models, language)?;
        for held in [false, true] {
            let set = if held { "held" } else { "tune" };
            for (i, line) in script(language, held).iter().enumerate() {
                let voice = voices(held).start + i % 5;
                let speed = SPEEDS[(i / 2) % 3];
                // The Chinese voices: the second set uses the other four.
                let voice = match language {
                    Language::Zh => usize::from(held) * 4 + i % 4,
                    _ => voice,
                };
                let sound = speak(&mouth, line, voice, speed)?;
                write(
                    &dir.join(format!("{}-{set}-{i}.wav", language.code())),
                    &sound,
                )?;
                refs.push_str(&format!(
                    "{}-{set}-{i}.wav\t{}\t{line}\n",
                    language.code(),
                    language.code()
                ));
            }
        }
        eprintln!("made {}", language.code());
    }
    fs::write(dir.join("refs.tsv"), refs)?;
    Ok(())
}

fn units(language: Language, text: &str) -> Vec<String> {
    let kept: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    if language == Language::Zh {
        kept.chars()
            .filter(|c| !c.is_whitespace())
            .map(String::from)
            .collect()
    } else {
        kept.split_whitespace().map(String::from).collect()
    }
}

fn distance(a: &[String], b: &[String]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (diagonal + usize::from(x != y))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

fn rank(mut values: Vec<f64>) -> String {
    if values.is_empty() {
        return "-".into();
    }
    values.sort_by(f64::total_cmp);
    let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
    format!(
        "median {:.0} p95 {:.0} (n {})",
        at(0.5),
        at(0.95),
        values.len()
    )
}

fn memory() -> String {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmHWM")).map(String::from))
        .unwrap_or_default()
}

/// Seconds of processor time this process has used, over all its threads.
fn busy() -> f64 {
    let stat = fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let fields: Vec<&str> = stat
        .rsplit_once(") ")
        .map_or("", |s| s.1)
        .split(' ')
        .collect();
    let ticks = |i: usize| {
        fields
            .get(i)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    (ticks(11) + ticks(12)) / 100.0
}

struct Heard {
    text: Option<String>,
    /// Audio time, in ms after speech ended, when the request came out.
    after: Option<f64>,
    discarded: usize,
}

type Transcribe<'a> = dyn FnMut(&[f32]) -> Result<(String, f64)> + 'a;

/// Plays one clip through `core` as its audio arrives. `transcribe` returns the
/// words and how long they took; they are handed back that much audio later.
fn play(core: &mut Core, clip: &[f32], end: usize, transcribe: &mut Transcribe) -> Result<Heard> {
    let start = Instant::now();
    let at = |samples: usize| start + Duration::from_secs_f64(samples as f64 / RATE as f64);
    let mut heard = Heard {
        text: None,
        after: None,
        discarded: 0,
    };
    // Jobs under way: (audio sample when done, turn, words).
    let mut queue: Vec<(usize, u64, String)> = Vec::new();
    let mut blocks = clip.chunks(FRAME);
    let mut clock = 0;
    loop {
        let mut effects = Vec::new();
        match blocks.next() {
            Some(block) => {
                clock += block.len();
                effects = core.sound(block, at(clock))?;
            }
            // The clip is over and words are still being made.
            None => match queue.iter().map(|q| q.0).min() {
                Some(done) => clock = clock.max(done),
                None => break,
            },
        }
        // A result is ready at its own sample, not at the block's end.
        while let Some(i) = queue.iter().position(|q| q.0 <= clock) {
            let (done, turn, text) = queue.remove(i);
            for effect in core.transcribed(turn, text, at(done)) {
                if let Effect::Tell(Event::Said(text)) = effect {
                    heard.say(text, (done as f64 - end as f64) / 16.0);
                }
            }
        }
        for effect in effects {
            match effect {
                Effect::Transcribe(job) => {
                    let (text, ms) = transcribe(&job.sound)?;
                    queue.push((clock + (ms * 16.0) as usize, job.turn, text));
                }
                Effect::Tell(Event::Said(text)) => {
                    heard.say(text, (clock as f64 - end as f64) / 16.0);
                }
                Effect::Tell(Event::Discard) => heard.discarded += 1,
                _ => {}
            }
        }
    }
    Ok(heard)
}

impl Heard {
    fn say(&mut self, text: String, after: f64) {
        self.after = Some(after);
        self.text = Some(match self.text.take() {
            Some(before) => format!("{before} {text}"),
            None => text,
        });
    }
}

/// A core that transcribes everything, as if the program were always busy.
fn core(models: &Path, language: Language) -> Result<Core> {
    let mut core = Core::new(
        Vad::new(&models.join("vad/silero_vad.onnx"))?,
        None,
        language,
    );
    core.busy(true);
    Ok(core)
}

fn hear(models: &Path, dir: &Path, language: Language, held: bool) -> Result<()> {
    let set = if held { "held" } else { "tune" };
    let babble = wav(&dir.join("babble.wav"))?;
    let loaded = Instant::now();
    let ear = Ear::new(models, language)?;
    println!(
        "{} {set}: loaded in {} ms",
        language.code(),
        loaded.elapsed().as_millis()
    );
    for (name, noise) in NOISES {
        let (mut wrong, mut total, mut requests_right) = (0, 0, 0);
        let (mut direct, mut unended) = (0, 0);
        let (mut noticed, mut to_text, mut asr, mut discards) =
            (Vec::new(), Vec::new(), Vec::new(), 0);
        for (i, line) in script(language, held).iter().enumerate() {
            let speech = wav(&dir.join(format!("{}-{set}-{i}.wav", language.code())))?;
            let clip = mixed(&speech, &babble, i * 7919, noise);
            let end = RATE / 2 + speech.len();
            let mut said: Vec<String> = Vec::new();
            let heard = play(&mut core(models, language)?, &clip, end, &mut |sound| {
                let t = Instant::now();
                let text = ear.hear(sound, &[])?;
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                asr.push(ms);
                said.push(text.clone());
                Ok((text, ms))
            })?;
            // The same clip with words that cost nothing: when the end was noticed.
            let mut replay = said.into_iter();
            let free = play(&mut core(models, language)?, &clip, end, &mut |_| {
                Ok((replay.next().unwrap_or_default(), 0.0))
            })?;
            unended += usize::from(free.after.is_none());
            // The recogniser alone on the clip, as when a key marks the end.
            direct += distance(
                &units(language, line),
                &units(language, &ear.hear(&clip, &[])?),
            );
            let text = heard.text.unwrap_or_default();
            let errors = distance(&units(language, line), &units(language, &text));
            wrong += errors;
            total += units(language, line).len();
            requests_right += usize::from(errors == 0);
            discards += heard.discarded;
            noticed.extend(free.after);
            to_text.extend(heard.after);
            if errors > 0 && name == "clean" {
                println!("  said {line:?} heard {text:?}");
            }
        }
        println!(
            "  {name}: words wrong {:.3} ({wrong}/{total}), requests exact {requests_right}/10, early starts thrown away {discards}",
            wrong as f64 / total as f64
        );
        println!(
            "    recogniser alone: words wrong {:.3} ({direct}/{total}); end never noticed {unended}/10",
            direct as f64 / total as f64
        );
        println!("    end noticed ms: {}", rank(noticed));
        println!("    end to text ms: {}", rank(to_text));
        println!("    transcription ms: {}", rank(asr));
    }
    println!("  {}", memory());
    Ok(())
}

fn wake(models: &Path, dir: &Path) -> Result<()> {
    let babble = wav(&dir.join("babble.wav"))?;
    let mut wake = Wake::new(&models.join("kws"))?;
    let mut vad = Vad::new(&models.join("vad/silero_vad.onnx"))?;
    let mut run = |clip: &[f32]| -> Result<usize> {
        vad.reset();
        wake.reset()?;
        let mut woke = 0;
        for block in clip.as_chunks::<FRAME>().0 {
            vad.speech(block)?;
            woke += usize::from(wake.hear(block)?);
        }
        woke += usize::from(wake.finish()?);
        Ok(woke)
    };
    for (name, noise) in NOISES {
        for held in [false, true] {
            let mut found = 0;
            for voice in voices(held) {
                for i in 0..4 {
                    let speech = wav(&dir.join(format!("wake-{voice}-{i}.wav")))?;
                    found += usize::from(run(&mixed(&speech, &babble, voice * 31 + i, noise))? > 0);
                }
            }
            println!(
                "wake {name} {}: {found}/20 woke",
                if held { "held" } else { "tune" }
            );
        }
    }
    let (mut falses, mut seconds) = (0, 0.0);
    for (_, noise) in NOISES {
        for voice in 0..10 {
            for (i, said) in CHATTER.iter().enumerate() {
                let speech = wav(&dir.join(format!("other-{voice}-{i}.wav")))?;
                let clip = mixed(&speech, &babble, voice * 101 + i, noise);
                seconds += clip.len() as f64 / RATE as f64;
                let woke = run(&clip)?;
                if woke > 0 {
                    println!("  false wake: voice {voice}, {:?}", said);
                }
                falses += woke;
            }
        }
    }
    // The five other languages are talk too.
    for language in Language::ALL.into_iter().filter(|l| *l != Language::En) {
        for set in ["tune", "held"] {
            for i in 0..10 {
                let clip = mixed(
                    &wav(&dir.join(format!("{}-{set}-{i}.wav", language.code())))?,
                    &babble,
                    i,
                    Noise::None,
                );
                seconds += clip.len() as f64 / RATE as f64;
                falses += run(&clip)?;
            }
        }
    }
    println!(
        "false wakes: {falses} in {:.2} h = {:.2} per hour; {}",
        seconds / 3600.0,
        falses as f64 * 3600.0 / seconds,
        memory()
    );
    Ok(())
}

/// Runs the waiting path at the pace a microphone delivers, and reads how much
/// processor it took.
fn idle(models: &Path, dir: &Path) -> Result<()> {
    let babble = wav(&dir.join("babble.wav"))?;
    let quiet = mixed(&[0.01; 16], &[1e-3, -2e-3, 1.5e-3], 0, Noise::None)[RATE..].to_vec();
    for (name, source) in [("quiet room", quiet), ("people talking", babble)] {
        let mut core = Core::new(
            Vad::new(&models.join("vad/silero_vad.onnx"))?,
            Some(Wake::new(&models.join("kws"))?),
            Language::En,
        );
        let blocks = 60 * RATE / FRAME;
        let mut sound = source.iter().copied().cycle();
        let (before, start) = (busy(), Instant::now());
        for n in 0..blocks {
            let block: Vec<f32> = sound.by_ref().take(FRAME).collect();
            core.sound(&block, Instant::now())?;
            let due = Duration::from_millis((n as u64 + 1) * 32);
            std::thread::sleep(due.saturating_sub(start.elapsed()));
        }
        let used = busy() - before;
        println!(
            "waiting, {name}: {:.2}% of one core over {:.0} s",
            100.0 * used / start.elapsed().as_secs_f64(),
            start.elapsed().as_secs_f64()
        );
    }
    println!("{}", memory());
    Ok(())
}

fn echo(models: &Path, dir: &Path) -> Result<()> {
    let reply = wav(&dir.join("reply.wav"))?;
    let ear = Ear::new(models, Language::En)?;
    // What the room gives back: quieter, late, with one reflection.
    let echoed = |i: usize, gain: f32| -> f32 {
        let at = |delay: usize| {
            i.checked_sub(delay)
                .and_then(|j| reply.get(j))
                .copied()
                .unwrap_or(0.0)
        };
        gain * at(640) + gain * 0.4 * at(2080)
    };
    for gain in [0.1f32, 0.3, 0.6] {
        for cancel in [true, false] {
            let (mut alone, mut stops) = (0, 0);
            for voice in 0..10 {
                let stop = wav(&dir.join(format!("stop-{voice}.wav")))?;
                // The person speaks over the reply, three seconds in.
                let from = 3 * RATE;
                let mut core = core(models, Language::En)?;
                core.speaking(true);
                let now = Instant::now();
                let mut effects = Vec::new();
                for start in (0..reply.len() + RATE).step_by(FRAME) {
                    let range = start..start + FRAME;
                    let mic: Vec<f32> = range
                        .clone()
                        .map(|i| {
                            echoed(i, gain)
                                + i.checked_sub(from)
                                    .and_then(|j| stop.get(j))
                                    .copied()
                                    .unwrap_or(0.0)
                                    * 0.5
                        })
                        .collect();
                    let far: Vec<f32> = range
                        .map(|i| reply.get(i).copied().unwrap_or(0.0))
                        .collect();
                    if cancel {
                        core.played(&far);
                    }
                    let out = core.sound(&mic, now + Duration::from_millis(start as u64 / 16))?;
                    for effect in out {
                        if matches!(effect, Effect::Quiet) && start < from {
                            alone += 1;
                        }
                        effects.push(effect);
                    }
                    let jobs: Vec<_> = effects
                        .drain(..)
                        .filter_map(|e| match e {
                            Effect::Transcribe(job) => Some(job),
                            Effect::Tell(Event::Stop) => {
                                stops += 1;
                                None
                            }
                            _ => None,
                        })
                        .collect();
                    for job in jobs {
                        let text = ear.hear(&job.sound, &[])?;
                        let told = core.transcribed(job.turn, text, now);
                        stops += told
                            .iter()
                            .filter(|e| matches!(e, Effect::Tell(Event::Stop)))
                            .count();
                    }
                }
            }
            println!(
                "echo at {gain}, cancelling {cancel}: cut itself off {alone} times in 10 replies, \"stop\" heard {stops}/10"
            );
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [models, dir, what, rest @ ..] = &args[..] else {
        anyhow::bail!("measure <models> <dir> make|hear <lang> <tune|held>|wake|idle|echo");
    };
    let (models, dir) = (PathBuf::from(models), PathBuf::from(dir));
    match what.as_str() {
        "make" => make(&models, &dir),
        "hear" => {
            let language = Language::ALL
                .into_iter()
                .find(|l| rest.first().is_some_and(|r| r == l.code()))
                .context("which language")?;
            hear(
                &models,
                &dir,
                language,
                rest.get(1).is_some_and(|s| s == "held"),
            )
        }
        "wake" => wake(&models, &dir),
        "ends" => ends(&models, &dir),
        "cancel" => cancel(&dir, &models),
        "mics" => mics(),
        "idle" => idle(&models, &dir),
        "echo" => echo(&models, &dir),
        other => anyhow::bail!("there is no `{other}`"),
    }
}

/// How loudness gating changes when the end is noticed, on the set that may be
/// looked at.
fn ends(models: &Path, dir: &Path) -> Result<()> {
    let babble = wav(&dir.join("babble.wav"))?;
    let mut vad = Vad::new(&models.join("vad/silero_vad.onnx"))?;
    for drop in [200.0, 12.0, 15.0, 18.0, 22.0] {
        for (name, noise) in NOISES {
            let (mut after, mut never, mut early) = (Vec::new(), 0, 0);
            for i in 0..10 {
                let speech = wav(&dir.join(format!("en-tune-{i}.wav")))?;
                let clip = mixed(&speech, &babble, i * 7919, noise);
                let end = RATE / 2 + speech.len();
                let mut turns = Turns::new(drop);
                vad.reset();
                let mut found = None;
                for (n, block) in clip.as_chunks::<FRAME>().0.iter().enumerate() {
                    if let Some(Turn::Ended(_)) = turns.push(block, vad.speech(block)?) {
                        found = Some((n + 1) * FRAME);
                        break;
                    }
                }
                match found {
                    Some(at) if at < end => early += 1,
                    Some(at) => after.push((at - end) as f64 / 16.0),
                    None => never += 1,
                }
            }
            println!(
                "drop {drop} {name}: cut short {early}, never {never}, ms {}",
                rank(after)
            );
        }
    }
    Ok(())
}

/// What is left of a played reply after cancelling, under a few settings.
fn cancel(dir: &Path, models: &Path) -> Result<()> {
    use sonora::{
        config::{EchoCanceller, HighPassFilter, NoiseSuppression},
        AudioProcessing, Config, StreamConfig,
    };
    let reply = wav(&dir.join("reply.wav"))?;
    let mut vad = Vad::new(&models.join("vad/silero_vad.onnx"))?;
    let echoed = |i: usize| -> f32 {
        let at = |delay: usize| {
            i.checked_sub(delay)
                .and_then(|j| reply.get(j))
                .copied()
                .unwrap_or(0.0)
        };
        0.3 * at(640) + 0.12 * at(2080)
    };
    for (name, noise, delay) in [
        ("cancel", false, None),
        ("cancel+noise", true, None),
        ("delay 40", false, Some(40)),
    ] {
        let stream = StreamConfig::new(RATE as u32, 1);
        let mut apm = AudioProcessing::builder()
            .config(Config {
                echo_canceller: Some(EchoCanceller::default()),
                high_pass_filter: Some(HighPassFilter::default()),
                noise_suppression: noise.then(NoiseSuppression::default),
                ..Config::default()
            })
            .capture_config(stream)
            .render_config(stream)
            .build();
        vad.reset();
        let (mut clean, mut mic) = (Vec::new(), Vec::new());
        let mut out = [0.0f32; 160];
        let mut ignored = [0.0f32; 160];
        for start in (0..reply.len()).step_by(160) {
            let far: Vec<f32> = (start..start + 160)
                .map(|i| reply.get(i).copied().unwrap_or(0.0))
                .collect();
            let near: Vec<f32> = (start..start + 160).map(echoed).collect();
            apm.process_render_f32(&[&far], &mut [&mut ignored])?;
            if let Some(ms) = delay {
                apm.set_stream_delay_ms(ms)?;
            }
            apm.process_capture_f32(&[&near], &mut [&mut out])?;
            mic.extend_from_slice(&near);
            clean.extend_from_slice(&out);
        }
        print!("{name}: dB removed / speech likelihood per half second:");
        for (c, m) in clean.chunks(RATE / 2).zip(mic.chunks(RATE / 2)) {
            let mut most = 0.0f32;
            for block in c.as_chunks::<FRAME>().0 {
                most = most.max(vad.speech(block)?);
            }
            print!(
                " {:.0}/{most:.1}",
                10.0 * (power(m) / power(c).max(1e-12)).log10()
            );
        }
        println!();
    }
    Ok(())
}

/// Lists the microphones and checks a missing one is refused. Opens nothing.
fn mics() -> Result<()> {
    for m in hanzo_voice::mic::microphones()? {
        println!(
            "{}{} [{}]",
            if m.default { "* " } else { "  " },
            m.name,
            m.id
        );
    }
    let (to, _from) = std::sync::mpsc::channel::<hanzo_voice::mic::Signal>();
    match hanzo_voice::mic::Capture::open(Some("pulseaudio:nothing-here"), to) {
        Err(refusal) => println!("a microphone that is not there: {refusal}"),
        Ok(_) => anyhow::bail!("opened a microphone that is not there"),
    }
    Ok(())
}
