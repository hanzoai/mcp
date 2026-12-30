//! The computers of an organisation: one asked by name (`ask`), and all of them
//! watched (`watch`). A watched computer's seat pushes its list over the kept
//! circuit; nothing is asked twice. A watched screen is pushed the same way, as
//! [`View`]s.

mod device;
mod door;
mod view;
mod visit;
mod watch;

pub use device::{Device, Id};
pub use door::{ask, computers};
pub use view::{Part, View};
pub use visit::{visit, Button, Command, Picture, Saw, VOICE};
pub use watch::{follow, watch, Computer, ALIVE};

/// Who a request is from, as the far computer is told: it holds an agent to
/// what an agent may do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Caller {
    Person,
    #[default]
    Agent,
}

impl Caller {
    fn header(self) -> &'static str {
        match self {
            Caller::Person => "person",
            Caller::Agent => "agent",
        }
    }
}

/// A seat request's payload: the action, then each parameter as key and value.
/// Little-endian: u16 length and the action, u16 count, then u16 length and the
/// key, u32 length and the value.
pub fn encode(method: &str, params: &[(String, String)]) -> Vec<u8> {
    let mut b = Vec::new();
    let short = |b: &mut Vec<u8>, s: &str| {
        b.extend_from_slice(&(s.len() as u16).to_le_bytes());
        b.extend_from_slice(s.as_bytes());
    };
    short(&mut b, method);
    b.extend_from_slice(&(params.len() as u16).to_le_bytes());
    for (key, value) in params {
        short(&mut b, key);
        b.extend_from_slice(&(value.len() as u32).to_le_bytes());
        b.extend_from_slice(value.as_bytes());
    }
    b
}
