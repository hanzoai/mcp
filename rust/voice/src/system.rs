//! The system's own voice, for what the speech model could not say: `say` on
//! macOS, System.Speech on Windows, speech-dispatcher's `spd-say` elsewhere.

use std::{
    io::{self, Write},
    process::{Child, Command, Stdio},
    thread,
};

use crate::Language;

/// Something being said by the system. Dropping it cuts it off.
pub(crate) struct Aloud {
    child: Child,
}

/// The program that says `text`, and what it reads from its input.
#[cfg(target_os = "macos")]
fn program(language: Language, text: &str) -> (Command, Option<&str>) {
    let mut command = Command::new("say");
    // The system's own voice is used for English; the others are picked by
    // their locale.
    if language != Language::En {
        let list = Command::new("say").args(["-v", "?"]).output();
        let list = list.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        if let Some(name) = list.ok().as_deref().and_then(|l| voice(l, language)) {
            command.args(["-v", name]);
        }
    }
    command.args(["-f", "-"]);
    (command, Some(text))
}

#[cfg(target_os = "windows")]
fn program(language: Language, text: &str) -> (Command, Option<&str>) {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let script = format!(
        "$ErrorActionPreference='Stop'; Add-Type -AssemblyName System.Speech; \
         $in=New-Object IO.StreamReader([Console]::OpenStandardInput(),[Text.Encoding]::UTF8); \
         $out=New-Object System.Speech.Synthesis.SpeechSynthesizer; \
         $out.SelectVoiceByHints('NotSet','NotSet',0,[Globalization.CultureInfo]'{}'); \
         $out.Speak($in.ReadToEnd())",
        language.code()
    );
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(NO_WINDOW);
    (command, Some(text))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn program(language: Language, text: &str) -> (Command, Option<&str>) {
    let mut command = Command::new("spd-say");
    command.args(["-w", "-l", language.code(), "--", text]);
    (command, None)
}

/// The first voice in `say -v ?` made for `language`: a name, which may hold
/// spaces, then a locale, then `#` and a sample.
#[cfg(any(target_os = "macos", test))]
fn voice(list: &str, language: Language) -> Option<&str> {
    let wanted = match language {
        Language::Zh => "zh_CN".to_string(),
        other => format!("{}_", other.code()),
    };
    list.lines().find_map(|line| {
        let (name, locale) = line
            .split('#')
            .next()?
            .trim_end()
            .rsplit_once(char::is_whitespace)?;
        locale.starts_with(&wanted).then(|| name.trim_end())
    })
}

impl Aloud {
    /// Starts saying `text`; `done` is called when it has ended, cut off or
    /// not. An error where the system has no voice of its own.
    pub(crate) fn start(
        text: &str,
        language: Language,
        done: impl FnOnce() + Send + 'static,
    ) -> io::Result<Aloud> {
        let (mut command, input) = program(language, text);
        command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Aloud::run(command, input, done)
    }

    fn run(
        mut command: Command,
        input: Option<&str>,
        done: impl FnOnce() + Send + 'static,
    ) -> io::Result<Aloud> {
        let mut child = command.spawn()?;
        if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
            stdin.write_all(input.as_bytes())?;
        }
        let out = child.stdout.take();
        // Its output closes when it ends: waiting on that needs no polling.
        thread::spawn(move || {
            if let Some(mut out) = out {
                let _ = io::copy(&mut out, &mut io::sink());
            }
            done();
        });
        Ok(Aloud { child })
    }

    /// Whether it said it all, once `done` has been called.
    pub(crate) fn finish(mut self) -> bool {
        self.child.wait().is_ok_and(|status| status.success())
    }
}

impl Drop for Aloud {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            // speech-dispatcher goes on speaking after its client is gone.
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let _ = Command::new("spd-say").arg("-S").status();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_voice_is_picked_by_its_locale() {
        let list = "Albert              en_US    # Hello\n\
                    Eddy (French (France)) fr_FR    # Bonjour\n\
                    Meijia              zh_TW    # 你好\n\
                    Tingting            zh_CN    # 你好\n";
        assert_eq!(voice(list, Language::Fr), Some("Eddy (French (France))"));
        assert_eq!(voice(list, Language::Zh), Some("Tingting"));
        assert_eq!(voice(list, Language::Pl), None);
    }

    // Runs `cat` and a missing program: nothing is said aloud.
    #[cfg(unix)]
    #[test]
    fn the_end_is_told_and_a_missing_voice_is_an_error() {
        let (told, ended) = std::sync::mpsc::channel();
        let mut command = Command::new("cat");
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let aloud = Aloud::run(command, Some("Done."), move || {
            let _ = told.send(());
        })
        .unwrap();
        ended
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("told of the end");
        assert!(aloud.finish());
        let nothing = Command::new("hanzo-voice-no-such-program");
        assert!(Aloud::run(nothing, None, || {}).is_err());
    }
}
