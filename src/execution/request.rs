//! What an fsb that the user ran asks of the keeper: a command in its run.
use std::ffi::{OsStr, OsString};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::backend::Place;
use crate::core::Joining;
use crate::wire::{Frame, Kind, Wire, pack, unpack};

/// Of one release only, as both ends are the same program in all but rare cases.
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, PartialEq)]
pub struct Request {
    pub joining: Joining,
    pub command: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    /// The command gets the terminal that its fsb is in, and is in the session of that.
    pub own_terminal: bool,
    pub place: Place,
}

impl Request {
    pub fn send(&self, wire: &Wire, files: &[RawFd]) -> std::io::Result<()> {
        let Joining { name, asked, start, installed } = &self.joining;
        let fields = [
            VERSION.into(),
            name.clone().into_bytes(),
            pack(asked.iter().map(pack)),
            bytes(start),
            pack(installed.iter().map(|path| bytes(path))),
            pack(self.command.iter().map(|word| word.as_bytes())),
            pack(self.env.iter().flat_map(|(name, value)| [name.as_bytes(), value.as_bytes()])),
            vec![u8::from(self.own_terminal)],
            pack(self.place.terminal.iter().map(|path| bytes(path))),
            pack(self.place.streams.iter().map(|path| bytes(path))),
        ];
        wire.send(Kind::Join, &fields.each_ref().map(Vec::as_slice), files)
    }

    pub fn from(frame: &Frame) -> Result<Self, String> {
        if frame.field(0) != VERSION.as_bytes() {
            return Err(format!("the run was started by another version of fsb than {VERSION}"));
        }
        Self::read(frame).ok_or_else(|| "the run does not understand this fsb".into())
    }

    fn read(frame: &Frame) -> Option<Self> {
        let text = |field: Vec<u8>| String::from_utf8(field).ok();
        let paths = |at: usize| -> Option<Vec<PathBuf>> {
            Some(unpack(frame.field(at))?.iter().map(|path| path_of(path)).collect())
        };
        let asked = match unpack(frame.field(2))?.first() {
            Some(asked) => Some(unpack(asked)?.into_iter().map(text).collect::<Option<_>>()?),
            None => None,
        };
        let command = words(frame.field(5))?;
        if command.is_empty() {
            return None;
        }
        Some(Self {
            joining: Joining {
                name: text(frame.field(1).to_vec())?,
                asked,
                start: path_of(frame.field(3)),
                installed: paths(4)?,
            },
            command,
            env: pairs(frame.field(6))?,
            own_terminal: frame.field(7) == [1],
            place: Place { terminal: paths(8)?.pop(), streams: paths(9)? },
        })
    }
}

/// Words, such as those of a command, out of a field.
pub fn words(field: &[u8]) -> Option<Vec<OsString>> {
    Some(unpack(field)?.iter().map(|word| OsStr::from_bytes(word).into()).collect())
}

/// Names and values, such as those of an environment, out of a field.
pub fn pairs(field: &[u8]) -> Option<Vec<(OsString, OsString)>> {
    let words = words(field)?;
    let (pairs, rest) = words.as_chunks::<2>();
    rest.is_empty()
        .then(|| pairs.iter().map(|[name, value]| (name.clone(), value.clone())).collect())
}

fn bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().as_bytes().to_vec()
}

fn path_of(bytes: &[u8]) -> PathBuf {
    OsStr::from_bytes(bytes).into()
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    /// Each mix of what can be there or not, and of what is odd in it.
    #[test]
    fn a_request_arrives_as_it_was_sent() {
        let odd = || OsStr::from_bytes(b"\xff \n\0").to_os_string();
        for bits in 0..64 {
            let has = |bit: u32| bits & (1 << bit) != 0;
            let request = Request {
                joining: Joining {
                    name: "a".into(),
                    asked: has(0).then(|| if has(1) { vec!["--clone".into()] } else { vec![] }),
                    start: odd().into(),
                    installed: if has(2) { vec![odd().into(), "/b".into()] } else { vec![] },
                },
                command: vec!["/bin/sh".into(), odd(), "".into()],
                env: if has(3) { vec![("A".into(), "".into()), (odd(), odd())] } else { vec![] },
                own_terminal: has(4),
                place: Place {
                    terminal: has(5).then(|| "/dev/ttys1".into()),
                    streams: if has(1) { vec!["/dev/null".into()] } else { vec![] },
                },
            };
            let (ours, theirs) = UnixStream::pair().unwrap();
            request.send(&Wire::new(ours), &[]).unwrap();
            let frame = Wire::new(theirs).receive().unwrap().unwrap();
            assert_eq!(Request::from(&frame).unwrap(), request);
        }
    }
}
