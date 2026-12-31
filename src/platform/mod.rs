//! Looks at this machine and project. It reads, and changes nothing.
mod facts;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;

pub use facts::discover;
pub use system::cache_dir;
