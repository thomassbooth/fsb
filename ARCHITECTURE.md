# Architecture

This is the design fsb is moving to. Until the [build order](#build-order) is done, the
code differs from it; the README says what fsb does today.

## What it is for

Assume that the code inside is hostile: a bad package, or a skill that was tampered
with. Let it run, and limit the damage to the one project it was started in.

| # | Requirement |
|---|---|
| 1 | Runs any command or agent on macOS and Linux, without a VM, Docker, a daemon or root. |
| 2 | Only the project, the agent's own home and the system's tools can be reached. The project is edited live. |
| 3 | What runs outside by itself cannot be changed: git's hooks and config, settings of editors and agents. |
| 4 | Any public address can be reached. This machine's servers and the local network cannot. |
| 5 | One project cannot affect another: each has its own agent homes, and only the login is shared. |
| 6 | Nothing is left running or behind, even if fsb is killed. |
| 7 | If a rule cannot be enforced, fsb does not start. If it is weaker on a system, fsb can say so. |
| 8 | `--dry-run` shows all that a run would be allowed. |
| 9 | Every security rule has a test that tries to break it. |

Limits on memory and CPU come later. The design leaves room for them.

**Out of scope:** exploits of the kernel, which need a VM to contain. Also, fsb cannot stop
an agent from sending out what it can read, or from putting bad code in files that you
run yourself later, such as a `Makefile`.

## The trust line

A process can give up powers, cannot get them back, and all that it starts inherits the
loss. A sandbox is a program that locks itself in and then becomes the agent.

```
TRUSTED    supervisor    your normal powers: proxy, terminal, cleanup
               |
           setup         builds the walls, locks itself in
               |
-----------  exec  ----------------------------------------------------
               |
HOSTILE    agent         and every program it starts
```

Only four things cross the line, so they are what to review most carefully:

1. the project folder
2. the agent's home, with its login
3. the proxy
4. the terminal

The supervisor never trusts what comes from below: not a path, a link, a file's content
or a request.

## The shape of the code

Pure code decides, and a thin layer around it acts.

```
arguments -> Options --+
                       +--> Policy --> Backend --> Running --> cleanup
machine   -> Facts ----+
             read          decide      enforce     supervise
```

```
src/
  main.rs            connects the parts, nothing else
  cli.rs             arguments -> Options
  discover.rs        the machine -> Facts; reads, never changes

  policy/            pure: no system calls
    mod.rs           Options, Facts and Policy, with their parts
    build.rs         Options + Facts -> Policy
    agents.rs        what each agent needs
    protected.rs     what must not be changed in a project

  sandbox/           enforces a Policy
    mod.rs           the Backend trait
    seatbelt.rs      macOS
    bubblewrap.rs    Linux, until namespaces/ replaces it
    namespaces/      user.rs, mounts.rs, process.rs, privileges.rs

  run/               supervises a run
    mod.rs           start, wait, clean up
    login.rs         shares an agent's login between its homes
    proxy.rs  terminal.rs  watchdog.rs
```

### Rules

1. `policy/` does not import `sandbox/` or `run/`, and does not touch files, processes or
   the network. What it needs to know is in `Facts`.
2. `#[cfg(target_os)]` stays out of `main.rs`, `cli.rs` and `policy/`.
3. `Backend` is the only trait, as it is the only part with several versions.
4. Whatever makes something removes it, in its `Drop`. The watchdog covers what must
   happen when fsb itself is killed.

## The types

A sketch of where they are going: names can change, but what belongs where should not.
`src/policy/mod.rs` has them as they are now. They live in `policy/` because it is the part
that all others depend on.

```rust
/// What is true of this machine and project. Found by looking, without judging.
struct Facts {
    home: PathBuf,
    start: PathBuf,             // where fsb was started
    project: PathBuf,           // the repository, or `start` outside one
    git: Option<Git>,
    program: Program,           // what the command's name leads to
    system: Vec<PathBuf>,       // tools and libraries on this system
    env: BTreeMap<OsString, OsString>,
    run_id: String,
}

struct Git {
    dir: PathBuf,
    common_dir: PathBuf,        // differs from `dir` in a worktree
    hooks: Option<PathBuf>,     // core.hooksPath
    author: Option<(String, String)>,
}

/// All that a run may do. What is not in here is denied.
struct Policy {
    command: Vec<OsString>,
    start: PathBuf,
    files: Vec<Access>,         // where two are about one path, the later counts
    network: Network,
    env: BTreeMap<OsString, OsString>,
}

enum Access {
    Read(PathBuf),
    Write(PathBuf),
    /// Not this very file or folder; what is in a folder is not meant.
    Keep(PathBuf),
    /// Nor anything in it, also if it does not exist yet.
    KeepAll(PathBuf),
}

struct Network {
    reach: Reach,
    local_ports: Vec<u16>,      // servers on this machine that were opened with --local
}

enum Reach {
    Public,                     // any address that is not private
    Listed(Vec<String>),        // only these domains
}

/// The ways across the trust line that exist only once a run has begun.
struct Doors<'a> {
    proxy: &'a Proxy,
    terminal: Option<&'a Terminal>,
}

trait Backend {
    /// Fails if the policy cannot be enforced here. Returns what is weaker than it says.
    fn check(&self, policy: &Policy) -> Result<Vec<Weakness>>;
    fn start(&self, policy: &Policy, doors: &Doors) -> Result<Running>;
}
```

The proxy's port is not in `Policy`: it is known only once the proxy has started, and
`--dry-run` must not start anything.

### An example

`fsb claude`, in a checkout of this repository at `~/Projects/floe-sandbox`:

```
command   /opt/homebrew/bin/claude
start     ~/Projects/floe-sandbox

read      the system's tools, Homebrew, ~/.rustup, ~/.cargo/bin
write     ~/Projects/floe-sandbox
write     ~/.fsb/projects/floe-sandbox-<hash>/homes/claude     its HOME
write     a temporary folder of this run

keep      .git itself, and .git/{hooks,config,config.worktree,modules,worktrees,...}
keep      .vscode  .idea  .envrc  .mcp.json  .codex  .cursor  .gemini
keep      .claude itself, and .claude/{settings.json,settings.local.json,hooks}

network   any public address, through the proxy
env       PATH, TERM, LANG and the like, and the git author
```

Your SSH keys, Keychain, other projects and the rest of your home are not named, so they
are out of reach.

## Homes and logins

Each agent has a home for each project, so what a bad skill leaves in one does not run in
another. Only the login, the token that an agent saves when you sign in, is shared:

```
~/.fsb/logins/claude/                          the shared login, out of the agent's reach
~/.fsb/projects/<project>/homes/claude/        its home, with a copy of the login
```

The supervisor copies it. Agents can save a file by putting a new one in its place, which
would break a link or a mount, and a copy works the same way on both systems.

1. Before a run, it puts the shared login in the project's home.
2. When the agent renews its login, it copies that back, and to other runs of that agent.
3. It takes back only a plain file of a sensible size, opened without following links, and
   only the fields it knows. Nothing else in a home is ever copied.

`policy/agents.rs` says which file and fields are an agent's login. Claude's are
`claudeAiOauth` in `.claude/.credentials.json`. An agent it has no entry for is signed in
to once for each project.

What this does not stop: a hostile agent can steal the login, or put another account's in
its place, and fsb cannot tell that from a renewal. Other projects would then send their
work to that account.

To test before building it: whether Claude notices a login that was renewed by another
run, what happens if two runs renew at once, and what it needs from `.claude.json` to
skip its first-run questions.

## How each system enforces it

| | Linux | macOS |
|---|---|---|
| Files | a mount namespace: others do not exist | Seatbelt: others are denied |
| Kept files that do not exist yet | removed as soon as they are made | cannot be made |
| A `.git` where there is none | an empty folder holds its place, read-only inside | cannot be made |
| Public internet | an empty network namespace, with a socket to the proxy | direct connections are denied, but for this machine |
| This machine's servers | not in the network namespace | those that ran before are denied, by port |
| Processes | a PID namespace: all end with the first one | found and killed by fsb |

### Where it is weaker

- **Linux:** a kept file that did not exist is there for a moment before it is removed,
  and another program could read it in that time.
- **macOS:** the agent shares this machine's `localhost`. To let it reach servers of its
  own, all ports are open but those already in use, so it can reach one you start later.
- **macOS:** a process that hides from the search can outlive the run. It stays inside
  Seatbelt.
- **Both:** the agent can make a repository in a folder of the project, as project
  generators do, and your own git obeys its config. fsb names new ones when the run ends,
  a few folders deep. It does not see changes to the config of one that was there before,
  and an editor that looks for repositories by itself could open one during the run.
- **Both:** the names of this machine's accounts can be read, as many tools look up their
  user in `/etc/passwd`.
- **Both:** programs that ignore proxy settings have no internet. That includes git over
  SSH, and anything over UDP.

## Tests

- `policy/`: fast unit tests from `Facts` to `Policy`, on any system.
- `sandbox/`: real attempts to escape, the same ones for each backend. A fake kernel would
  prove nothing.
- `tests/sandbox.rs`: fsb as a user runs it. It guards what works today during the rebuild.

## Build order

fsb works after each step.

1. Done: `Options`, `Facts`, `Policy` and `--dry-run`, with the behaviour unchanged.
2. `Backend`, with Seatbelt and bubblewrap behind it, and `run/` taken out of `main.rs`.
3. All traffic through the proxy, a home for each project, and shared logins.
4. The namespace backend, chosen with an option while it is new.
5. The same escape tests pass on both Linux backends: make it the default and remove
   bubblewrap.

## Open questions

1. **Does `--clone` stay as the way to review changes first?** It leaves out uncommitted
   changes today.
2. **What about `--local` without a port?** An empty network namespace can pass on named
   ports, but not all of them.
3. **Should fsb hide secrets in the project, such as `.env`?** Hiding them by default would
   break many programs that the agent runs.
