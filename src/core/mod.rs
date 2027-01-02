//! What a run may do, decided from what was asked for and what is true of this machine.
//! Nothing in here touches files, processes or the network, so all of it can be tested
//! as plain functions.
mod build;
mod capabilities;
mod error;
pub mod gitconfig;
mod join;
mod policy;
pub mod program;
mod protected;

pub use build::{build, command, project_name};
pub use capabilities::{Capabilities, Support, compare};
pub use error::Result;
pub use join::{Joining, admit, asked};
#[cfg(test)]
pub use policy::May;
pub use policy::{
    Access, Facts, Followed, Git, LocalServers, Network, OPTIONS_FILE, Options, Policy, Sites,
    Workspace, one_line, write_line,
};
