# Architecture

How fsb is built, and what is still to come: see the [build order](#build-order). The
README says what fsb does today.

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

## What happens in a run

| Step | Where |
|---|---|
| 1. Read the request | `cli/` |
| 2. Find the facts, and what this machine can enforce | `platform/` |
| 3. Build the policy, and check that it can be enforced | `core/` |
| 4. Prepare: folders, proxy, whatever the backend needs | `execution/`, `backend/` |
| 5. Lock down, then become the command | `backend/` |
| 6. Watch: signals, exit status, later time and memory | `execution/` |
| 7. Clean up | `execution/`, `backend/` |

Steps 1 to 3 change nothing, and `--dry-run` ends after them. These rules hold for the rest:

1. If any restriction fails, the command does not start.
2. What fsb inherited, such as open files, is closed to the command: an open file works
   whatever the rules say.
3. The watchdog, proxy and guard run before the command does.
4. Cleanup ends the processes before it touches files, or the agent could swap one.
5. Cleanup works even if fsb is killed: the watchdog ends the processes.

## The shape of the code

Pure code decides, and a thin layer around it acts.

```
src/
  main.rs  lib.rs    connects the parts
  git.rs             runs git as you, outside the sandbox
  cli/               arguments -> Options

  core/              pure: no system calls
    policy.rs        Options, Facts and Policy
    build.rs         Options + Facts -> Policy
    capabilities.rs  Policy + Capabilities -> what falls short
    agents.rs        what each agent needs
    login.rs         which login is the newer one, and all that is taken from its file
    protected.rs     what must not be changed in a project
    error.rs

  platform/          the machine -> Facts and Capabilities; reads, never changes
    facts.rs         the project, its repository, the command
    macos/  linux/   tools and paths, and detection.rs

  execution/         supervises a run, outside the sandbox
    lifecycle.rs     start, wait, clean up
    home.rs          fills an agent's home, and shares its login
    folder.rs        files in a folder that an agent can write to
    workspace.rs  proxy.rs  terminal.rs  watchdog.rs

  backend/           holds a run to its policy
    mod.rs           the SandboxBackend trait
    macos/           seatbelt.rs  profile.rs
    linux/           bubblewrap.rs  landlock.rs  guard.rs  place.rs  link.rs

tests/               filesystem.rs  homes.rs  networking.rs  lifecycle.rs  security.rs
```

### Rules

1. `core/` does not import any other part, and does not touch files, processes or the
   network. What it needs to know is in `Facts`.
2. `#[cfg(target_os)]` stays in `platform/`, `backend/` and `watchdog.rs`.
3. `SandboxBackend` is the only trait, as it is the only part with several versions.
4. Whatever makes something removes it, in its `Drop`. The watchdog covers what must
   happen when fsb itself is killed.

### What to avoid

| Avoid | Why |
|---|---|
| One enormous `Sandbox` struct | It mixes policy, execution and what is special to a system. |
| Code for one system in the core | Changes become dangerous, and testing hard. |
| An abstraction for each system call | It hides what happens and gains nothing. |
| Taking Linux and macOS for the same | They can enforce different things. |
| Silent fallbacks | They give a false sense of protection. |
| Many crates early | They add work, and isolate nothing. |

One interface does not fit each mechanism, and none is made for it. A backend is a whole
way to hold a run to its policy, and is free to combine what it needs: the one for Linux
uses bubblewrap, Landlock, a guard for files and a link to the proxy together.

## The types

`core/policy.rs` has `Options` (what was asked for), `Facts` (what is true) and `Policy`
(all that a run may do; what is not in it is denied). The proxy's port is not in `Policy`:
it is known only once the proxy has started, and `--dry-run` must not start anything.

`backend/mod.rs` has the trait. A backend opens what a run needs, gives a
command that locks itself in, and says at the end what it had to remove.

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
~/.fsb/projects/<project>/state/claude/        what fsb remembers of that home
~/.fsb/setup/claude/                           what the user wants in each home
```

The agent can reach only the home. A project is a repository with all of its worktrees, as
they share a git folder and can affect each other anyway, or else the folder.

`execution/home.rs` copies the setup in at each run, and remembers what it copied, so that
what the user takes out of the setup goes from the homes too. An agent could have left a
link in its home that leads to the user's files, so all of this goes through
`execution/folder.rs`, which never follows one.

The supervisor copies it. Agents can save a file by putting a new one in its place, which
would break a link or a mount, and a copy works the same way on both systems.

1. Before a run, it puts the shared login in the project's home.
2. When the agent renews its login, it copies that back, and to other runs of that agent.
   It looks once a second. To tell who has the newer one, it remembers the login that the
   two had when they were last the same: `sync` in `core/login.rs` decides.
3. It takes back only a plain file of a sensible size, opened without following links, and
   only the fields it knows. Nothing else in a home is ever copied.

`core/agents.rs` says which file and fields are an agent's login. Claude's are
`claudeAiOauth` in `.claude/.credentials.json`. An agent it has no entry for is signed in
to once for each project.

What this does not stop: a hostile agent can steal the login, or put another account's in
its place, and fsb cannot tell that from a renewal. Other projects would then send their
work to that account.

Claude also asks its first questions, and to sign in, if `.claude.json` does not say that
they were answered. So fsb writes that in a home that has no such file, with the login.

Still to test with a real login: whether Claude notices a login that was renewed by another
run, and what happens if two runs renew at once.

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

### Capabilities

`platform/` finds how well this machine can enforce each protection, and `core/` compares
that with what the policy needs. Nothing is ever weaker without a word:

| Support | Meaning | What fsb does |
|---|---|---|
| `Full` | enforced | |
| `Limited` | always weaker on this system | `--dry-run` shows it |
| `Weaker` | weaker because of how this machine is | says so at each run |
| `Missing` | an agent could get out | does not start, and says what to do |

A new protection gets a field in `Capabilities`. `compare` takes that apart field by field,
so it does not compile until the new one is in it.

On Linux before 6.12, sockets without a file cannot be closed while the network is open.
Through one of the display's, an agent could read what you type. So fsb does not start if
the display or a program of yours has one, and `--only-listed` works all the same.

## Tests

- `core/`: fast unit tests from `Facts` to `Policy`, on any system.
- `tests/`: the real program as a user runs it, with real attempts to escape. The same
  ones for each backend: a fake kernel would prove nothing.

## Build order

fsb works after each step.

1. Done: `Options`, `Facts`, `Policy` and `--dry-run`.
2. Done: this layout, with Seatbelt and bubblewrap behind `SandboxBackend`.
3. Done: capabilities. fsb says where it protects less, or does not start.
4. seccomp on Linux, to block system calls that agents do not need.
5. A home for each project and shared logins: done. All traffic through the proxy.
6. The namespace backend, chosen with an option while it is new. When the same escape
   tests pass on both Linux backends, it is the default and bubblewrap goes.
7. Limits on time, memory and CPU. Linux can enforce them; macOS can only watch and stop.

A library for other programs and a config file may come later. The config belongs in your
home folder: in the project, an agent could loosen its own sandbox for the next run.

## Open questions

1. **Does `--clone` stay as the way to review changes first?** It leaves out uncommitted
   changes today.
2. **What about `--local` without a port?** An empty network namespace can pass on named
   ports, but not all of them.
3. **Should fsb hide secrets in the project, such as `.env`?** Hiding them by default would
   break many programs that the agent runs.
