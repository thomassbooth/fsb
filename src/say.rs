//! What fsb tells the user beside the output of the command.
use std::fmt::Display;
use std::io::{self, Write};

/// Nothing comes of it if it cannot be said, as when the window was closed: `eprintln!` would
/// end fsb then, with a status that is not the command's.
pub fn say(what: impl Display) {
    let _ = writeln!(io::stderr(), "fsb: {what}");
}
