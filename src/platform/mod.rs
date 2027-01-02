//! Looks at this machine and project. It reads, and changes nothing.
mod facts;
mod gitconfig;
mod gitfolder;
mod networks;
#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod system;

pub use facts::{discover, home, options};
pub use networks::{Local, networks};
pub use system::cache_dir;
pub use system::detection::capabilities;
#[cfg(target_os = "linux")]
pub use system::detection::{can_be_opened_up, watch};
