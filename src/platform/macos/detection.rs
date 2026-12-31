//! What this Mac can enforce.
use std::path::Path;

use crate::core::{Capabilities, Policy, Support};

pub fn capabilities(_: &Policy) -> Capabilities {
    Capabilities {
        isolation: if Path::new("/usr/bin/sandbox-exec").is_file() {
            Support::Full
        } else {
            Support::Missing("/usr/bin/sandbox-exec is needed, and is not there".into())
        },
        leftovers: Support::Limited(
            "a process that hides can go on after the run, though still locked in".into(),
        ),
        local_servers: Support::Limited(
            "servers that start on this machine during the run can be reached".into(),
        ),
        // Seatbelt keeps files from being made, and there are no sockets without a file.
        ..Default::default()
    }
}
