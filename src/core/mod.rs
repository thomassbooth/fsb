//! What a run may do, decided from what was asked for and what is true of this machine.
//! Nothing in here touches files, processes or the network, so all of it can be tested
//! as plain functions.
pub mod agents;
mod build;
mod capabilities;
mod error;
mod login;
mod policy;
mod protected;

pub use build::{build, project_name};
pub use capabilities::{Capabilities, Support, compare};
pub use error::Result;
pub use login::{Login, Sync, sync};
pub use policy::{
    Access, AgentFiles, Facts, Git, LocalServers, Network, Options, Policy, Workspace,
};
