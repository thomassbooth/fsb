//! What a run may do, decided from what was asked for and what is true of this machine.
//! Nothing in here touches files, processes or the network, so all of it can be tested
//! as plain functions.
mod build;
mod capabilities;
mod error;
mod policy;
pub mod program;
mod protected;

pub use build::{build, project_name};
pub use capabilities::{Capabilities, Support, compare};
pub use error::Result;
pub use policy::{
    Access, Facts, Git, LocalServers, Network, Options, Policy, Sites, Socket, Workspace, one_line,
    write_line,
};
