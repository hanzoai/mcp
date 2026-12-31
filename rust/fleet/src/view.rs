//! What a seat pushes to a watcher after `watch`: one [`View`] to an event
//! frame, one at a time. The next is sent when the watcher says `seen`.
//!
//! Bytes: a mark, a little-endian u32 length, that many bytes of JSON, then the
//! pictures.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The first byte; a sound packet starts with 1 and an event in words with `{`.
const MARK: u8 = 2;

/// Where one JPEG of a frame goes, in the picture's pixels, and its length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub len: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// How things stand: mode, paused, held steps, windows and the screen.
    Seat(Value),
    /// What changed of a picture `w` by `h`, as number `at`. The JPEGs follow in
    /// the order of `parts`.
    Frame {
        at: u64,
        w: u32,
        h: u32,
        parts: Vec<Part>,
    },
    /// The screen can no longer be watched.
    Gone(String),
}

impl View {
    pub fn write(&self, pictures: &[u8]) -> Vec<u8> {
        // Numbers, names and JSON values always serialize.
        let json = serde_json::to_vec(self).unwrap_or_default();
        let n = u32::try_from(json.len()).unwrap_or(u32::MAX);
        [&[MARK][..], &n.to_le_bytes(), &json, pictures].concat()
    }

    /// The view and its pictures; nothing for any other payload.
    pub fn read(payload: &[u8]) -> Option<(View, &[u8])> {
        let (&MARK, rest) = payload.split_first()? else {
            return None;
        };
        let (n, rest) = rest.split_first_chunk::<4>()?;
        let (json, pictures) = rest.split_at_checked(u32::from_le_bytes(*n) as usize)?;
        Some((serde_json::from_slice(json).ok()?, pictures))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_marked_payload_is_a_view() {
        let gone = View::Gone("locked".into());
        let bytes = gone.write(b"jpg");
        assert_eq!(View::read(&bytes), Some((gone, &b"jpg"[..])));
        let n = bytes.len();
        for bad in [
            &[][..],
            &[1, 0, 0, 0, 0],
            br#"{"event":"lines"}"#,
            &bytes[..4],
            &bytes[..n - 4],
            &[MARK, 2, 0, 0, 0, b'{', b'}'],
        ] {
            assert_eq!(View::read(bad), None, "{bad:?}");
        }
    }
}
