mod agent;
mod isolation;
mod proxy;
mod session;
mod terminal;
mod workspace;

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Output, Stdio};

use isolation::{Access, LocalServers, Network, Rules};
use session::Watchdog;
use terminal::Terminal;
use workspace::Workspace;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "\
usage: fsb [OPTIONS] [--] COMMAND [ARGS...]

Runs a coding agent, or any other COMMAND, with this project and the internet, and
nothing else of yours: not your other files, keys, environment or local servers.

It works in this very folder, or all of the git repository that it is in. Git's hooks
and config, and settings of editors and agents, cannot be changed.

Each agent has a home folder of its own in ~/.fsb/homes, so you log in once.

  --clone          work in a clone, and bring changes back as a branch, fsb/<id>
  --only-listed    allow only HTTPS to common package registries, GitHub and the
                   agent's own service
  --allow DOMAIN   as --only-listed, with DOMAIN too, or *.DOMAIN for its subdomains
  --read PATH      also allow reading PATH
  --env NAME       pass the environment variable NAME in
  --local [PORT]   also allow connecting to the server on PORT of this machine, such as
                   a local model, or without PORT to all servers on it
  --agent NAME     treat COMMAND as the agent NAME; the usual ones are known
";

const DOMAINS: &[&str] = &[
    "github.com",
    "api.github.com",
    "codeload.github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "registry.npmjs.org",
    "index.crates.io",
    "static.crates.io",
    "pypi.org",
    "files.pythonhosted.org",
    "proxy.golang.org",
    "sum.golang.org",
];

const PASSED_ENV: &[&str] = &["PATH", "TERM", "COLORTERM", "LANG", "LC_ALL", "LC_CTYPE"];

struct Options {
    agent: Option<String>,
    clone: bool,
    only_listed: bool,
    local_servers: LocalServers,
    domains: Vec<String>,
    reads: Vec<PathBuf>,
    env: Vec<String>,
    command: Vec<OsString>,
}

fn parse(args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut args = args.peekable();
    let mut options = Options {
        agent: None,
        clone: false,
        only_listed: false,
        local_servers: LocalServers::Only(Vec::new()),
        domains: DOMAINS.iter().map(|d| d.to_string()).collect(),
        reads: Vec::new(),
        env: Vec::new(),
        command: Vec::new(),
    };
    while let Some(flag) = args.next_if(|a| a.as_encoded_bytes().starts_with(b"-")) {
        if flag == "--" {
            break;
        }
        let flag = flag.to_string_lossy().into_owned();
        let switch = match flag.as_str() {
            "--clone" => Some(&mut options.clone),
            "--only-listed" => Some(&mut options.only_listed),
            _ => None,
        };
        if let Some(switch) = switch {
            *switch = true;
            continue;
        }
        if flag == "--local" {
            // No command is named by digits alone, so those are a port.
            let digits = |arg: &OsString| arg.as_encoded_bytes().iter().all(u8::is_ascii_digit);
            match args.next_if(|arg| !arg.is_empty() && digits(arg)) {
                Some(port) => options.local_servers.add(&port.to_string_lossy())?,
                None => options.local_servers = LocalServers::All,
            }
            continue;
        }
        if !["--agent", "--allow", "--read", "--env"].contains(&flag.as_str()) {
            return Err(format!("unknown option {flag}\n\n{USAGE}").into());
        }
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        let value = value.into_string().map_err(|_| format!("{flag} needs UTF-8 text"))?;
        match flag.as_str() {
            "--agent" if agent::is_name(&value) => options.agent = Some(value),
            "--agent" => return Err(format!("--agent {value}: not a name").into()),
            "--allow" => {
                options.only_listed = true;
                options.domains.push(value.to_ascii_lowercase());
            }
            "--read" => options
                .reads
                .push(fs::canonicalize(&value).map_err(|e| format!("--read {value}: {e}"))?),
            _ => options.env.push(value),
        }
    }
    options.command = args.collect();
    if options.command.is_empty() {
        return Err(USAGE.into());
    }
    #[cfg(target_os = "linux")]
    if options.only_listed && !options.local_servers.is_none() {
        return Err("--local does not go with --only-listed on Linux".into());
    }
    if options.agent.is_none() {
        options.agent = agent::of_program(&options.command[0]).map(String::from);
    }
    if let Some(agent) = &options.agent {
        options.domains.extend(agent::domains(agent).iter().map(|d| d.to_string()));
    }
    Ok(options)
}

fn on_path(program: impl AsRef<Path>) -> Option<PathBuf> {
    let program = program.as_ref();
    if program.components().count() > 1 {
        return Some(program.to_path_buf());
    }
    env::split_paths(&env::var_os("PATH")?).map(|dir| dir.join(program)).find(|path| path.is_file())
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !output.status.success() {
        return Err(
            format!("git {}: {}", args[0], String::from_utf8_lossy(&output.stderr).trim()).into()
        );
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_string())
}

struct Sandbox {
    id: String,
    dir: PathBuf,
    workspace: Workspace,
    home: PathBuf,
    agent_home: PathBuf,
    /// None if the internet is open.
    proxy_port: Option<u16>,
    #[cfg(target_os = "linux")]
    link: Option<isolation::link::Link>,
    /// Ports of servers that were on this machine before.
    closed_ports: Vec<u16>,
    options: Options,
    watchdog: Watchdog,
}

impl Sandbox {
    fn command(
        &self,
        cwd: &Path,
        command: &[OsString],
        terminal: Option<&Terminal>,
    ) -> Result<Command> {
        let mut files: Vec<_> = self.options.reads.iter().cloned().map(Access::Read).collect();
        files.extend([&self.dir, &self.agent_home].map(|path| Access::Write(path.clone())));
        files.extend(self.workspace.access());
        files.extend(terminal::redirected().into_iter().map(Access::Inspect));
        let rules = Rules {
            home: &self.home,
            files,
            terminal: terminal.map(|t| t.path.as_path()),
            network: match self.proxy_port {
                Some(proxy_port) => Network::Listed {
                    proxy_port,
                    local_servers: self.options.local_servers.clone(),
                    #[cfg(target_os = "linux")]
                    proxy_socket: self.link.as_ref().ok_or("no way to the proxy")?.socket.clone(),
                },
                None => Network::Open { closed: self.closed_ports.clone() },
            },
        };
        let mut child = rules.command(command)?;
        child.current_dir(cwd).env_clear();
        for name in PASSED_ENV.iter().copied().chain(self.options.env.iter().map(String::as_str)) {
            if let Some(value) = env::var_os(name) {
                child.env(name, value);
            }
        }
        if let Some(port) = self.proxy_port {
            for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
                child.env(name, format!("http://127.0.0.1:{port}"));
            }
            for name in ["NO_PROXY", "no_proxy"] {
                child.env(name, "localhost,127.0.0.1,::1");
            }
            child.env("NODE_USE_ENV_PROXY", "1");
        }
        child
            .env("HOME", &self.agent_home)
            .env("TMPDIR", self.dir.join("tmp"))
            .env("CLAUDE_CODE_TMPDIR", self.dir.join("tmp"))
            .env("SHELL", isolation::SHELL)
            .env(session::MARKER, &self.id);
        if self.home.join(".rustup").is_dir() {
            child.env("RUSTUP_HOME", self.home.join(".rustup"));
        }
        let path = env::var_os("PATH").unwrap_or_default();
        child.env("PATH", &path);
        isolation::add_tools(&mut child, &path, &self.dir);
        child.envs(self.workspace.env());
        let slave = terminal.map(Terminal::slave_fd);
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            child.pre_exec(move || {
                // A new session drops the real controlling terminal.
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                if let Some(fd) = slave
                    && libc::ioctl(fd, libc::TIOCSCTTY as _, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(child)
    }

    fn run(&self) -> Result<ExitStatus> {
        let terminal = Terminal::open()?;
        let mut command =
            self.command(self.workspace.start(), &self.options.command, terminal.as_ref())?;
        if let Some(terminal) = &terminal {
            terminal.attach(&mut command)?;
        }
        let mut child = command.spawn()?;
        self.watchdog.begin(child.id() as i32)?;
        // Drop our copies of the slave, or the relay never sees the end of output.
        drop(command);
        let relay = terminal.map(Terminal::relay).transpose()?;
        let status = child.wait()?;
        self.watchdog.end()?;
        drop(relay);
        Ok(status)
    }

    /// Runs git on the clone inside the sandbox: its hooks and config are untrusted.
    fn sandboxed_git(&self, args: &[&str]) -> Result<String> {
        let command: Vec<OsString> = ["git"].iter().chain(args).map(OsString::from).collect();
        let output = self.output(&command)?;
        if !output.status.success() {
            return Err(format!(
                "git {}: {}",
                args[0],
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        Ok(String::from_utf8(output.stdout)?.trim_end().to_string())
    }

    fn output(&self, command: &[OsString]) -> Result<Output> {
        let child = self
            .command(self.workspace.root(), command, None)?
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        self.watchdog.begin(child.id() as i32)?;
        let output = child.wait_with_output();
        self.watchdog.end()?;
        Ok(output?)
    }

    /// Brings the clone's commits back as a branch. None if nothing changed.
    fn import(&self, repo: &Path, base: &str) -> Result<Option<String>> {
        if !self.sandboxed_git(&["status", "--porcelain"])?.is_empty() {
            self.sandboxed_git(&["add", "-A"])?;
            self.sandboxed_git(&["commit", "--no-verify", "-qm", "Uncommitted work from sandbox"])?;
        }
        if self.sandboxed_git(&["rev-parse", "HEAD"])? == base {
            return Ok(None);
        }
        let bundle = self.dir.join("work.bundle");
        let bundle_text = bundle.to_str().ok_or("sandbox path is not UTF-8")?;
        self.sandboxed_git(&["bundle", "create", "-q", bundle_text, "HEAD", &format!("^{base}")])?;
        if !fs::symlink_metadata(&bundle)?.file_type().is_file() {
            return Err("the sandbox replaced its bundle".into());
        }
        let branch = format!("fsb/{}", self.id);
        git(
            repo,
            &[
                "-c",
                "fetch.fsckObjects=true",
                "fetch",
                "-q",
                "--no-tags",
                "--no-write-fetch-head",
                bundle_text,
                &format!("HEAD:refs/heads/{branch}"),
            ],
        )?;
        Ok(Some(branch))
    }
}

fn close_inherited_files() {
    // SAFETY: plain descriptor calls.
    unsafe {
        // Files our caller left open must not reach the sandbox.
        for fd in 3..1024 {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
}

fn run() -> Result<ExitStatus> {
    let mut options = parse(env::args_os().skip(1))?;
    let home = fs::canonicalize(env::var_os("HOME").ok_or("HOME is not set")?)?;
    isolation::check()?;
    close_inherited_files();
    let mut random = [0u8; 4];
    io::Read::read_exact(&mut fs::File::open("/dev/urandom")?, &mut random)?;
    let id = format!("{:08x}", u32::from_ne_bytes(random));
    let watchdog = Watchdog::start(&id)?;
    session::forward_signals();
    let program = on_path(&options.command[0])
        .ok_or_else(|| format!("{}: command not found", options.command[0].to_string_lossy()))?;
    options.reads.extend(agent::install_paths(&program, &home));
    if let Some(agent) = &options.agent {
        options.reads.extend(agent::install_folders(agent, &home));
    }

    let here = env::current_dir()?;
    let repo = git(&here, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from);
    let dir = workspace::make_dir(&isolation::cache_dir(&home), repo.as_deref(), &id)?;
    let agent_home = match &options.agent {
        Some(agent) => home.join(".fsb/homes").join(agent),
        None => dir.join("home"),
    };
    if [&dir, &home, &program, &here].iter().any(|path| path.to_str().is_none()) {
        return Err("a path is not UTF-8".into());
    }
    fs::create_dir(dir.join("tmp"))?;
    isolation::prepare(&dir)?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&agent_home)?;
    // By its path, so that what the shell would find is what runs.
    options.command[0] = program.clone().into();
    let made = if options.clone {
        Workspace::copy(&here, repo.as_deref(), &dir)
    } else {
        Workspace::here(&here, repo.as_deref(), &home)
    };
    let workspace = match made {
        Ok(workspace) => workspace,
        Err(error) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(error);
        }
    };
    // Before the proxy starts, as that listens too.
    let mut closed_ports = match &options.local_servers {
        LocalServers::All => Vec::new(),
        LocalServers::Only(open) => {
            let mut ports = isolation::busy_ports()?;
            ports.retain(|port| !open.contains(port));
            ports
        }
    };
    if !options.only_listed {
        // These ports are closed for every machine, and the internet needs a few.
        closed_ports.retain(|port| {
            let needed = [22, 80, 443].contains(port);
            if needed {
                eprintln!("fsb: the agent can reach the server on port {port} of this machine");
            }
            !needed
        });
    }
    let (proxy_port, refused) = if options.only_listed {
        let (port, refused) = proxy::start(options.domains.clone())?;
        (Some(port), refused)
    } else {
        Default::default()
    };
    #[cfg(target_os = "linux")]
    let link = proxy_port.map(|port| isolation::link::Link::start(&id, port)).transpose()?;
    let sandbox = Sandbox {
        id,
        dir,
        workspace,
        home,
        agent_home,
        proxy_port,
        #[cfg(target_os = "linux")]
        link,
        closed_ports,
        options,
        watchdog,
    };

    #[cfg(target_os = "linux")]
    let guard = isolation::Guard::start(&sandbox.workspace.access())?;
    let status = sandbox.run();
    #[cfg(target_os = "linux")]
    for path in guard.finish() {
        eprintln!("fsb: removed {}, which the agent may not make", path.display());
    }
    for (domain, error) in refused.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        match error {
            None => eprintln!("fsb: blocked {domain} (to allow it: --allow {domain})"),
            Some(error) => eprintln!("fsb: could not reach {domain}: {error}"),
        }
    }
    let keep = match &sandbox.workspace {
        Workspace::Here { .. } => false,
        Workspace::Empty { root } => {
            fs::read_dir(root).map_or(true, |mut files| files.next().is_some())
        }
        Workspace::Clone { repo, base, .. } => match sandbox.import(repo, base) {
            Ok(Some(branch)) => {
                eprintln!("fsb: changes are on branch {branch}");
                false
            }
            Ok(None) => false,
            Err(error) => {
                eprintln!("fsb: could not bring the changes back: {error}");
                true
            }
        },
    };
    if keep {
        eprintln!("fsb: files kept in {}", sandbox.workspace.root().display());
    } else if let Err(error) = fs::remove_dir_all(&sandbox.dir) {
        eprintln!("fsb: could not delete {}: {error}", sandbox.dir.display());
    }
    status
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if env::args_os().next().is_some_and(|name| Path::new(&name).ends_with("fsb-link")) {
        let Err(error) = isolation::link::inside();
        eprintln!("fsb: {error}");
        return ExitCode::from(125);
    }
    match run() {
        Ok(status) => {
            ExitCode::from(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8)
        }
        Err(error) => {
            eprintln!("fsb: {error}");
            ExitCode::from(125)
        }
    }
}
