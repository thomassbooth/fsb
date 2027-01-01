//! Supervises a run, from outside the sandbox.
mod folder;
mod home;
mod lifecycle;
mod proxy;
mod terminal;
mod watchdog;
mod workspace;

pub use lifecycle::supervise;
pub use terminal::OwnTerminal;
pub use workspace::RunDir;
