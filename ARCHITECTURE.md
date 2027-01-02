# Architecture

How fsb is built, and what is still to come: see the [build order](#build-order). The
README says what fsb does today.

## What it is for

Assume that the code inside is hostile: a bad package, or a skill that was tampered
with. Let it run, and limit the damage to the one project it was started in.

| # | Requirement |
|---|---|
| 1 | Opens a terminal, or runs any command, on macOS and Linux, without a VM, Docker, a daemon or root. |
| 2 | Only the project, the project's own home and the system's tools can be reached. The project is edited live. |
| 3 | What runs outside by itself cannot be changed: git's hooks and config, settings of editors and coding agents. |
| 4 | Any public address can be reached. This machine's servers and the local network cannot. |
| 5 | One project cannot affect another: each has a home of its own. |
| 6 | Nothing is left running or behind, even if fsb is killed. |
| 7 | If a rule cannot be enforced, fsb does not start. If it is weaker on a system, fsb can say so. |
| 8 | `--dry-run` shows all that a run would be allowed. |
| 9 | Every security rule has a test that tries to break it. |

fsb knows nothing of any one tool. The exceptions are the settings files in a project that
other programs obey, and a variable that Claude Code needs to find its temporary folder.

Limits on memory and CPU come later. The design leaves room for them.

**Out of scope:** exploits of the kernel, which need a VM to contain. Also, fsb cannot stop
the command from sending out what it can read, or from putting bad code in files that you
run yourself later, such as a `Makefile`.

## The trust line

A process can give up powers, cannot get them back, and all that it starts inherits the
loss. A sandbox is a program that locks itself in and then becomes the command.

```
TRUSTED    supervisor    your normal powers: proxy, terminal, cleanup
               |
           setup         builds the walls, locks itself in
               |
-----------  exec  ----------------------------------------------------
               |
HOSTILE    command       and every program it starts
```

Only five things cross the line, so they are what to review most carefully:

1. the project folder
2. the project's home, with the logins in it
3. the proxy
4. the terminal
5. a Unix socket outside, if the user let one in with `--socket`

fsb only opens that socket, and does not see what goes through it: whatever listens there
decides what the sandbox may do, and has to treat all that it gets as hostile. fsb says so at
each run. It refuses a socket that is, or is reached by a link, where a sandbox of the project
can write, as the last run could have put a link there that leads to any other socket.

What a run may do is asked for in three places. `~/.fsb/options` and the command line are the
user's, and may hold anything. `FSB_OPTIONS` is not trusted as much, as a `.env` that a run
wrote can set it for the next one. So it may only allow less, or pick what the file names in a
line with `may`: a folder of sockets, or a variable. Whatever it holds, the policy is never wider
than without it, but for those. A socket is compared by where it really is with the folder as the
file has it, so no link leads out of the folder, and a folder that became a link allows nothing.
fsb does not start where a sandbox can write the file, or a link that leads to it.

This holds only for that variable. `HOME` says where the file is, and `PATH` which fsb and which
command are run, so who can set those needs no option.

The terminal is one that fsb makes, and copies to yours: a program can type into the terminal
it is in, and what reads yours is your shell. With `--own-terminal` the command gets the
terminal that fsb is in. So that is refused unless fsb leads the session of that terminal and
no other program is in the session.

The supervisor never trusts what comes from below: not a path, a link, a file's content
or a request. On Linux that includes the part of fsb inside, which shares the sandbox with the
commands. What it says has one fixed size, is never waited for, and can only bring about that a
command counts as ended, or that the run ends. So an exit status from a sandbox can be a lie.

A run that has a name can be joined through a socket in `~/.fsb/runs`. Who can connect there can
run commands in that sandbox, so the folder is closed to other users, and no sandbox is given a
folder that it is in, or a path in it: on Linux, to see a socket is to be able to connect to it.
A join never changes what the run may do. If it asks for other options, it is refused.

## What happens in a run

| Step | Where |
|---|---|
| 1. Read the request | `cli/`, with the file from `platform/` |
| 2. Find the facts, and what this machine can enforce | `platform/` |
| 3. Build the policy, and check that it can be enforced | `core/` |
| 4. Prepare: folders, proxy, whatever the backend needs | `execution/`, `backend/` |
| 5. Lock down, then become the command | `backend/` |
| 6. Watch: signals, exit status, later time and memory | `execution/` |
| 7. Clean up | `execution/`, `backend/` |

Steps 1 to 3 change nothing, and `--dry-run` ends after them. From step 4 on there are two
processes outside. The **keeper** has the run: the proxy, the guard, the watchdog and the folders.
It is in a session of its own, and lasts until the last command in the run has ended. Each `fsb`
that you run is a **client** of it, also the first: it has one command run, passes signals on,
copies the terminal, and exits as that command does. If a client is killed its command ends, and
the others go on. If the keeper is killed, the watchdog ends all of them. If a client's terminal
is gone, it gives the command three seconds to end, then kills it, and if that does not help it
ends itself.

With `--clone`, the keeper brings the work back at the end with git, which in the clone runs what
the sandbox has put in its config. So that is in the sandbox too, and goes on only while a client
waits for it, for two minutes at most. A signal ends it. What was not brought back is kept.

```
  fsb --name a      fsb --join a        one for each command, in your terminals
       |                 |
       +---- keeper -----+              proxy, guard, folders
                |
            watchdog                    ends what is left if the keeper is killed
```

- **macOS:** each client starts its own command, with the profile that the keeper gives it. So
  each is a sandbox of its own, with the same rules. Before the command becomes hostile it tells
  the keeper its session and waits for a word. The keeper tells the watchdog first. So there is
  no moment when a command runs and nobody would end it.
- **Linux:** the keeper starts one sandbox, with a part of fsb in it that starts each command when
  the keeper says so. So a command that joins has every restriction of the run, and nothing enters
  the namespaces from outside. The standard streams go in with the order. A terminal among them is
  the one that the client made, never yours, but with `--own-terminal`.

The keeper does one thing at a time. So a join either comes before the run ends, and holds it, or
after, and then it starts nothing. `specs/Keeper.md` has a model of that, with a kill at each step.

These rules hold:

1. If any restriction fails, the command does not start.
2. What fsb inherited, such as open files, is closed to the command: an open file works
   whatever the rules say.
3. The watchdog, proxy and guard run before the command does.
4. Cleanup ends the processes before it touches files, or the command could swap one.
5. Cleanup works even if fsb is killed: the keeper does it, and if that is killed, the watchdog
   ends the processes.

## The shape of the code

Pure code decides, and a thin layer around it acts.

```
src/
  main.rs  lib.rs    connects the parts
  git.rs             runs git as you, outside the sandbox
  processes.rs       finds and ends processes
  say.rs             what fsb tells the user beside the output of the command
  wire.rs            what the parts of fsb say to each other over a socket
  cli/               the user's file, FSB_OPTIONS and arguments -> Options

  core/              pure: no system calls
    policy.rs        Options, Facts and Policy
    build.rs         Options + Facts -> Policy
    join.rs          whether a command may join a run
    capabilities.rs  Policy + Capabilities -> what falls short
    program.rs       what a program in the home folder needs
    protected.rs     what must not be changed in a project
    gitconfig.rs     which of git's settings lead to files and programs
    error.rs

  platform/          the machine -> Facts and Capabilities; reads, never changes
    facts.rs         the project, its repository, the command
    gitconfig.rs     follows git's config to all that it leads to
    gitfolder.rs     finds the repository, and whether its git folder is its own
    networks.rs      the networks this machine is part of
    macos/  linux/   tools and paths, and detection.rs

  execution/         supervises a run, outside the sandbox
    client.rs        what the fsb that you run does: one command
    keeper.rs        has the run for as long as there are commands in it
    request.rs       what a client asks the keeper for
    runs.rs          the names of runs, and the sockets to join them
    lifecycle.rs     prepares a run, and cleans up
    borrowed.rs      writes to a repository without going by its config
    waiting.rs       lets git work at the end only while someone waits for it
    room.rs          the keeper's end to the part of fsb inside, on Linux
    foreground.rs    puts a command in front of a terminal
    home.rs          fills a project's home
    folder.rs        files in a folder that the sandbox can write to
    workspace.rs  proxy.rs  terminal.rs  watchdog.rs

  backend/           holds a run to its policy
    mod.rs           the SandboxBackend trait
    macos/           seatbelt.rs  profile.rs
    linux/           bubblewrap.rs  guard.rs  place.rs  link.rs  inside.rs

tests/               filesystem.rs  homes.rs  networking.rs  lifecycle.rs  joining.rs
                     security.rs
specs/               a model of the keeper: specs/run.sh
```

### Rules

1. `core/` does not import any other part, and does not touch files, processes or the
   network. What it needs to know is in `Facts`.
2. `#[cfg(target_os)]` stays in `platform/`, `backend/` and `processes.rs`.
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
uses bubblewrap, a guard for files, and links to the proxy and to allowed servers together.

So a backend has one of two ways to start a command. On macOS `command` gives one that locks
itself in. On Linux `room` starts bubblewrap with a part of fsb in it (`inside.rs`), which starts
the commands, each in a session of its own with the terminal that it is given. If bubblewrap had
the terminal, Ctrl-C would end the sandbox instead of reaching the command.

With `--own-terminal` the command gets the terminal that fsb leads the session of. On macOS the
command is in that session too, in a group of its own that is in front. So when that session is to
end, fsb itself is left out. Ctrl-Z can stop the command, and there is no shell to wake it, so fsb
does that at once. On Linux a terminal can be that of one session only, and the command's is
another: fsb lets go of it first, and takes it back when the command has ended.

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
write     ~/.fsb/projects/floe-sandbox-<hash>/home     its HOME
write     a temporary folder of this run

keep      .git itself, and .git/{hooks,config,config.worktree,modules,worktrees,...}
keep      .vscode  .idea  .envrc  .mcp.json  .codex  .cursor  .gemini
keep      .claude itself, and .claude/{settings.json,settings.local.json,hooks}

network   any public address, through the proxy
env       PATH, TERM, LANG, USER and the like, and the git author
```

Your SSH keys, Keychain, other projects and the rest of your home are not named, so they
are out of reach.

## What git's config leads to

To keep `.git/config` is not enough: it can include a file of the project, or name a folder of
hooks or a program there. `platform/gitconfig.rs` starts at each config that git reads for the
project, also the user's own and that of each worktree, and follows:

- `include` and `includeIf`, whether or not the condition holds now: the sandbox can change
  the branch
- `core.hooksPath` and `init.templateDir`, and hooks that are links
- settings that hold a command, such as `filter.*.clean` and `core.fsmonitor`: the program, and
  each word that is the path of a file

It names every link on the way too, and what does not exist yet. `core/protected.rs` keeps
those that the sandbox could change, with the folders on the way to them. It does not name the
others, as they are out of reach, and on Linux to keep a path is to show it. On Linux a
link cannot be kept, so fsb does not start if one of them is among the project's files.

Aliases are left out, as they run only when the user types one. So is what those programs and
hooks use in turn, which cannot be known.

Fsb itself runs git outside too, on what a sandbox may have left. In a folder of the project that
can be a whole repository, config and hooks included. So:

- `platform/gitfolder.rs` checks that the files and the git folder belong together before any rule
  is made from them. A `.git` can lead to another project, and so can `core.worktree`.
- `git.rs` allows no way to fetch: git fetches an object that is missing with a program that the
  config names.
- `git.rs` asks a repository only questions, with the few commands that run no hook or filter.
- With `--clone`, what is not committed is looked for with the config of the clone, and without
  asking the repositories within.
- The work comes back through a repository that fsb makes out of reach of every sandbox, in
  `execution/borrowed.rs`. It has a config of its own, and the objects and branches of yours. So
  nothing that the config of yours names can run, also what a later version of git adds to that.

## Homes

Each project has a home, so what a bad package or skill leaves in one does not run in
another:

```
~/.fsb/projects/<project>/home/      the only one of these that the sandbox can reach
~/.fsb/projects/<project>/state/     what fsb remembers of that home
~/.fsb/setup/                        what the user wants in each home
~/.fsb/options                       what the user wants in each run
~/.fsb/runs/                         the sockets on which runs with a name let others join
```

A project is a repository with all of its worktrees, as they share a git folder and can
affect each other anyway, or else the folder.

`execution/home.rs` copies from the setup what is new or changed since the last run, and
removes what is no longer in it. It does not renew the rest, as programs keep choices in the
same files. The sandbox could have left a link in the home that leads to the user's files,
so all of this goes through `execution/folder.rs`, which never follows one.

Logins are not shared: the user signs in once for each project. To share one, fsb would have
to know the file of each tool, and a project could use that file against the others. Pi, for
one, runs a key that begins with "!" as a command.

## How each system enforces it

| | Linux | macOS |
|---|---|---|
| Files | a mount namespace: others do not exist | Seatbelt: others are denied |
| Kept files that do not exist yet | removed as soon as they are made | cannot be made |
| A `.git` where there is none | an empty folder holds its place, read-only inside | cannot be made |
| Public internet | an empty network namespace, with a socket to the proxy | direct connections are denied, but for this machine |
| Unix sockets outside | each that is allowed is mounted, read-only | all are denied, but for the paths that are allowed |
| This machine's servers | not in the network namespace: a socket leads to each that is allowed | those that ran before are denied, by port |
| Processes | a PID namespace: all end with the first one | found and killed by fsb |

### Where it is weaker

- **Linux:** a kept file that did not exist is there for a moment before it is removed,
  and another program could read it in that time.
- **Linux:** a Unix socket in a folder that the sandbox can read can be connected to, as a
  read-only mount does not keep a program from that.
- **macOS:** the sandbox shares this machine's `localhost`. To let it reach servers of its
  own, all ports are open but those already in use, so it can reach one you start later.
- **macOS:** a process that hides from the search can outlive the run. It stays inside
  Seatbelt. To start itself anew all the time is no way to hide: fsb searches until it finds
  nothing new, for at most two seconds.
- **Both:** the sandbox can make a repository in a folder of the project, as project
  generators do, and your own git obeys its config. fsb names new ones when the run ends,
  a few folders deep. It does not see changes to the config of one that was there before,
  and an editor that looks for repositories by itself could open one during the run.
- **Both:** the names of this machine's accounts can be read, as many tools look up their
  user in `/etc/passwd`.
- **Both:** programs that ignore proxy settings have no internet. That includes git over SSH,
  most database programs, and anything over UDP.
- **Linux:** the sandbox's servers cannot be opened from outside, such as a dev server in a
  browser. Nor can `--local` open a port below 1024, on which only root could listen inside.

### Capabilities

`platform/` finds how well this machine can enforce each protection, and `core/` compares
that with what the policy needs. Nothing is ever weaker without a word:

| Support | Meaning | What fsb does |
|---|---|---|
| `Full` | enforced | |
| `Limited` | always weaker on this system | `--dry-run` shows it |
| `Weaker` | weaker because of how this machine is | says so at each run |
| `Missing` | the command could get out | does not start, and says what to do |

A new protection gets a field in `Capabilities`. `compare` takes that apart field by field,
so it does not compile until the new one is in it.

### The proxy

It is the only way out, so what it connects to is what can be reached. It looks a name up,
checks each address, and connects to the very address that it checked, as a name can lead
somewhere else a moment later. It refuses addresses that are not public, and all networks
that this machine is part of: with IPv6, a machine at home often has a public address.

`--only-listed` allows only HTTPS to the listed sites. On macOS it also closes `localhost`
but for the proxy and `--local`, where a run without it closes only the ports in use.

## Tests

- `core/`: fast unit tests from `Facts` to `Policy`, on any system.
- `tests/`: the real program as a user runs it, with real attempts to escape. The same
  ones for each backend: a fake kernel would prove nothing. Each project of a test has a
  made-up home folder with it, so the user's own is neither read nor changed.

## Build order

fsb works after each step.

1. Done: `Options`, `Facts`, `Policy` and `--dry-run`.
2. Done: this layout, with Seatbelt and bubblewrap behind `SandboxBackend`.
3. Done: capabilities. fsb says where it protects less, or does not start.
4. seccomp on Linux, to block system calls that few programs need.
5. Done: a home for each project, and all traffic through the proxy.
6. The namespace backend, chosen with an option while it is new. When the same escape
   tests pass on both Linux backends, it is the default and bubblewrap goes.
7. Limits on time, memory and CPU. Linux can enforce them; macOS can only watch and stop.
8. Done: `--socket`, which lets one Unix socket outside in.
9. Done: options for every run, in `~/.fsb/options` and `FSB_OPTIONS`. The file is in your home
   folder: in the project, the command could loosen its own sandbox for the next run.
10. Done: `--own-terminal`, for a program that opens a terminal only for fsb.
11. Done: a keeper for each run, and `--name` and `--join` to start more commands in one.

A library for other programs may come later. Until then they can run fsb: the README says which
lines of `--dry-run` they can rely on.

## Open questions

1. **Does `--clone` stay as the way to review changes first?** It leaves out uncommitted
   changes today.
2. **How to open a dev server in the browser on Linux?** The sandbox has a network of its own.
   An option could name a port to lead out.
3. **How to reach a database on another machine?** An option could name one address.
4. **Should fsb hide secrets in the project, such as `.env`?** Hiding them by default would
   break many programs that run in it.
