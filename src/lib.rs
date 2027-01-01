//! fsb runs a command so that it can harm only the project it was started in.
//! ARCHITECTURE.md says how the parts fit together.
mod backend;
mod cli;
mod core;
mod execution;
mod foreground;
mod git;
mod platform;

use std::env::{self, VarError};
use std::fs::File;
use std::io::Read;
use std::process::ExitCode;

use backend::Backend;
use core::{Options, Result};
use execution::{OwnTerminal, RunDir};

/// The whole program. It is no library for others yet: it forks, and handles the signals
/// of its process.
pub fn main() -> ExitCode {
    let result = match backend::inside() {
        Some(Err(error)) => Err(error),
        None => run(),
    };
    result.unwrap_or_else(|error| {
        eprintln!("fsb: {error}");
        ExitCode::from(125)
    })
}

fn run() -> Result<ExitCode> {
    let args = || env::args_os().skip(1);
    // These two work whatever is wrong with the user's file.
    let options = cli::parse(args(), Options::default())?;
    if options.help {
        print!("{}", cli::USAGE);
        return Ok(ExitCode::SUCCESS);
    }
    if options.version {
        println!("fsb {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    close_inherited_files();
    let home = platform::home()?;
    let options = cli::parse(args(), cli::file(&platform::options(&home)?, &home)?)?;
    let options = match env::var(cli::VARIABLE) {
        Ok(text) => cli::environment(options, &text)?,
        Err(VarError::NotPresent) => options,
        Err(VarError::NotUnicode(_)) => {
            return Err(format!("{} is not UTF-8", cli::VARIABLE).into());
        }
    };
    // Before fsb starts anything, which would be in the same terminal.
    let claims = options.own_terminal && !options.dry_run;
    let terminal = claims.then(OwnTerminal::claim).transpose()?;
    let facts = platform::discover(&options)?;
    let (id, cache) = (random_id()?, platform::cache_dir(&facts.home));
    let repo = facts.git.as_ref().map(|git| git.root.as_path());
    if options.dry_run {
        let policy = core::build(&options, &facts, &RunDir::next(&cache, repo, &id))?;
        print!("{policy}");
        print!("{}", core::compare(&policy, &platform::capabilities(&policy))?);
        return Ok(ExitCode::SUCCESS);
    }
    let dir = RunDir::make(&cache, repo, &id)?;
    let policy = core::build(&options, &facts, dir.path())?;
    let shortfalls = core::compare(&policy, &platform::capabilities(&policy))?;
    // Those that are always there would only be noise: --dry-run and the README have them.
    for why in shortfalls.weaker {
        eprintln!("fsb: less protected: {why}");
    }
    execution::supervise::<Backend>(id, dir, policy, terminal)
}

fn random_id() -> Result<String> {
    let mut random = [0u8; 4];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(format!("{:08x}", u32::from_ne_bytes(random)))
}

/// Files our caller left open must not reach the sandbox.
fn close_inherited_files() {
    for fd in 3..1024 {
        // SAFETY: a plain descriptor call.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}
