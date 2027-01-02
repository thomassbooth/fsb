# fsb

A light sandbox for macOS and Linux. It opens a terminal that can reach one project and the
internet, and nothing else of yours. Run coding agents, installs and builds in it as you
always do. There is no VM and no background service. It uses what the system has: Seatbelt
on macOS, and bubblewrap on Linux.

    cd my-project
    fsb                   # a terminal in the sandbox; exit leaves it
    fsb npm test          # or only one command
    fsb --clone npm test  # in a clone, whose changes come back as a branch
    fsb --dry-run         # shows what would be allowed, without running anything
    fsb --help            # all options

## Install

**There is no release yet, so for now install it [with Rust](#with-rust).** The downloads
below work from the first release on.

### macOS

On Apple silicon:

    sudo mkdir -p /usr/local/bin
    curl -fL https://github.com/thomassbooth/fsb/releases/latest/download/fsb-aarch64-apple-darwin.tar.gz | sudo tar -xz --no-same-owner -C /usr/local/bin

On Intel, use `fsb-x86_64-apple-darwin.tar.gz` instead. Nothing else is needed.

### Linux

1. Install bubblewrap:

       sudo apt install bubblewrap      # Debian, Ubuntu
       sudo dnf install bubblewrap      # Fedora
       sudo pacman -S bubblewrap        # Arch

2. Install fsb, for Intel or ARM, whichever you have:

       curl -fL https://github.com/thomassbooth/fsb/releases/latest/download/fsb-$(uname -m)-unknown-linux-musl.tar.gz | sudo tar -xz --no-same-owner -C /usr/local/bin

3. On Ubuntu 24.04 or later, let bubblewrap make user namespaces, which Ubuntu keeps
   programs from. This is for all programs that use bubblewrap, not only fsb:

       sudo curl -fL -o /etc/apparmor.d/bwrap https://raw.githubusercontent.com/thomassbooth/fsb/main/packaging/apparmor-bwrap
       sudo apparmor_parser -r /etc/apparmor.d/bwrap

### With Rust

    cargo install --git https://github.com/thomassbooth/fsb

On Linux, steps 1 and 3 are needed too.

### Update or remove

To update, install it again. To remove it, delete `/usr/local/bin/fsb`, or run
`cargo uninstall fsb` if you installed it with Rust. The projects' home folders, with the
logins in them, and your setup are in `~/.fsb`.

## What the sandbox can reach

It gets this project and the internet, and nothing else of yours.

- **Files:** it can change the project it is started in: the whole git repository, or
  the folder outside one. It can read system tools, Homebrew, Nix and Rust toolchains,
  and the few files in `/etc` that common tools need. On Linux it can read an app in `/opt`
  only if that is on your `PATH`, or is what you run. The rest of your files, keys and the
  Keychain are out of reach.
- **Kept as they are:** git's hooks and config, and settings that other programs act
  on, such as `.vscode`, `.envrc`, `.mcp.json` and `.claude/settings.json`. If git's config,
  or your own `~/.gitconfig`, leads to files of the project, those are kept too: config that
  it includes, folders of hooks, scripts that hooks are links to, and programs that it has git
  run, such as a filter. `fsb --dry-run` lists them.
- **New repositories:** outside a git repository it cannot make one there, as your
  own git would obey its config. If you want one, run `git init` before fsb. It can make
  them in folders of the project, and fsb names those afterwards: look at their
  `.git/config` and `.git/hooks` before you use git there. It can also lay out a folder so that
  git takes it for a repository without a `.git`: fsb does not, and says so at the next start.
- **A git folder somewhere else:** fsb uses one only if that names the project too, as it does
  for worktrees and submodules. For others, as `git init --separate-git-dir` makes them, set
  `GIT_DIR` and `GIT_WORK_TREE`. Else a sandbox could have your next run open another project.
- **Internet:** any public address, through a proxy that fsb runs. There is no direct way
  out. The proxy does not connect to your machine or to other devices on your network, and
  fsb tells you afterwards what it could not reach. See [the network](#the-network).
- **Environment:** only basics such as `PATH`, `TERM` and your user name are passed in.
- **Home:** each project has a home folder of its own, in `~/.fsb/projects`. It lasts, so
  you sign in to a tool once for each project. What a bad package or skill leaves in one
  does not run in another. The worktrees of a repository share theirs.
- **Afterwards:** whatever it left running is stopped, even if fsb is killed.
- **When its window is closed:** the command is told, as any other, and is ended if it still runs
  three seconds later. Start fsb with `nohup` if it is to go on.

### Your own settings

A new home is empty. What you want in all of them goes in `~/.fsb/setup`, laid out like a
home folder. The sandbox cannot reach that. For example:

    mkdir -p ~/.fsb/setup/.claude
    cp -L ~/.zshrc ~/.fsb/setup/
    cp -RL ~/.claude/settings.json ~/.claude/skills ~/.fsb/setup/.claude/

Before each run, fsb copies to the home what is new or changed there, and removes what you
have taken out. Copy only what you trust and every project may read. Leave out logins, and
all of a folder such as `~/.claude`: your conversations from other projects are in it.

### Options for every run

Options that you always want go in `~/.fsb/options`, one on each line, written as on the
command line but without quotes. The sandbox cannot change that file. For example:

    # Lines like this one are left out.
    --allow api.anthropic.com
    --read ~/fonts

A path in it begins with `/` or `~/`. The command line adds to these options, and cannot take
one back. `--help`, `--version`, `--name` and `--join` cannot be in the file.

The variable `FSB_OPTIONS` can hold options in the same way, one on each line, for a program
that starts fsb for you. Something in the project may have set it, such as a `.env` that the
last run wrote, so **it is trusted less**:

- It can allow less: `--clone`, `--only-listed` and `--allow DOMAIN`. If your file or the
  command line allow only listed sites already, it cannot add one.
- It can add a socket or a variable if a line in your file lets it:

      may --socket ~/gates
      may --env EDITOR

  The first is for each socket in that folder, and the second for that one variable. Write the
  folder with links followed, such as `/private/tmp` on macOS and not `/tmp`. A link in it that
  leads to a socket somewhere else is refused.
- With anything else in it, fsb does not start. At each run fsb says what it added.

fsb does not start either where a sandbox could change `~/.fsb/options`, such as in a project
that your file is a link into.

### The network

fsb sets `HTTP_PROXY` and `HTTPS_PROXY`, which most tools go by: curl, git over HTTPS, npm,
Python, Node and Go, for example. What does not go by them has no internet. That includes
git over SSH, UDP, and most database programs, so a database on another machine is out of
reach.

It can run servers of its own and reach them. On Linux it has a `localhost` of its own, so
**you cannot open a server that runs in it, such as a dev server, in your browser**. On
macOS you can.

### Allow more, or less

For a model on your own machine, open its port, such as Ollama's:

    fsb --local 11434

`--local` without a port opens all servers that run on your machine when fsb starts. On Linux
only ports from 1024 can be opened. `--read PATH` lets it read one
more file or folder, and `--env NAME` passes one more variable in.

`--socket PATH` lets it connect to one Unix socket outside. **Whatever
listens there decides what the sandbox may do**, with all the powers that it has itself. Name
only one that is made for programs you do not trust: through Docker's socket, or that of your
SSH agent, the sandbox could do as it likes with your files or keys. fsb says at each run
which socket is open.

- It has to be there when fsb starts. In the sandbox it has the path that `--dry-run` shows,
  which is the one you gave with links followed.
- It cannot be in the project or in a project's home folder, nor may a link there lead to it,
  as the sandbox could have left that link for your next run.
- On Linux, one that is made anew during the run is out of reach until the next run.

To have any of these in every run, see [options for every run](#options-for-every-run).

For something stricter:

- `--clone` works in a clone, and brings changes back as a branch, `fsb/<id>`. Your
  uncommitted changes are not in it. What is not committed in the clone at the end, fsb commits
  there, so that it comes back too. Git gets two minutes for that, and Ctrl-C stops
  it. Then, and if fsb is killed, the clone stays with all that is in it: in
  `~/Library/Caches/fsb` on macOS, and in `~/.cache/fsb` on Linux. Outside a git repository
  there is nothing to clone: the command starts in an empty folder there, which stays if it
  has files in it at the end.
- `--only-listed` allows only HTTPS to package registries and GitHub, and `--allow DOMAIN`
  adds one, such as `api.anthropic.com`, or `*.example.com` for all subdomains of a site but
  not the site itself. fsb names what it blocked. On macOS the sandbox cannot reach servers of
  its own then.

### Several commands in one sandbox

Give a run a name, and start more commands in it from other terminals:

    fsb --name app npm run dev
    fsb --join app                # a terminal beside it
    fsb --join app npm test

They share the project, the proxy and the temporary folder, and reach each other's servers on
`localhost`, but with `--only-listed` on macOS. On Linux they also see each other's processes.
Each `fsb` ends with its own command and has its exit status. **The run ends with its last
command**, whichever that is, and then whatever any of them left in the background is stopped.

- **The options are the run's.** What a run may do is decided when it starts. `--join` takes that
  as it is, and is refused if options with it, or in `FSB_OPTIONS`, are not just those that the run
  was started with. `--own-terminal` is for one command, so it can be given or not. What you have
  changed in `~/.fsb/options` since is for the next run.
- **The variables are the command's.** Which ones are passed in is the run's to say. Their values,
  such as of `TERM`, are from where you run `--join`.
- Start it in the project of that run. With `--clone` the command starts at the top of the clone.
- A program in your home folder runs only if the run can read it: start that with `--read`.
- A name has up to 64 letters, digits, `-`, `_` or `.`, and does not begin with `-` or `.`. One
  run at a time can have it.

**Two runs of one project share its home** even with different options. So what a run with few
limits trusts, such as a shell's settings, can come from one with more. Use the same options for a
project each time.

### For programs: what a run would be allowed

`--dry-run` prints a line for each thing: its kind, spaces, and a value that goes on to the end
of the line. Programs can rely on these:

| Kind | Value |
|---|---|
| `start` | the folder the command starts in |
| `project` | what has a home of its own: the folder, or the repository with all its worktrees |
| `root` | the folder it works in: the top of the repository or worktree, or of the clone |
| `home` | the project's home. Two folders are of one project if this is the same |
| `read`, `write` | a folder or file that it can read, or change too, but for what `keep` names |
| `socket` | a Unix socket outside that it can connect to |
| `env` | the name of a variable that it gets |

The first four are there once each, and the others any number of times. In each value a
backslash is shown as `\\`, and a character that could end the line or upset a terminal as `\n`
or `\u{1b}`. The other kinds are for people, and can change. Skip those you do not know. If
fsb would not start, it prints the reason to standard error and exits with 125.

`--version` prints `fsb` and the version, whatever is in your options.

### For programs: the exit status

fsb exits with the status of the command, or with 128 plus the number of the signal that ended
it, as a shell does. If fsb itself fails, such as when it does not start or does not find the
command, it says why on standard error and exits with 125. A command can exit with 125 too.

### Started by another program

A program that opens a terminal only to run fsb in it, such as a terminal multiplexer, can
add `--own-terminal`. The command then gets that very terminal, not one that fsb makes and
copies to it. So a program that asks the terminal what is in front finds the command, its
folder and its process, not fsb.

The command can type into that terminal, so nothing else may use it. fsb refuses the option
unless it leads the terminal's session and is alone in it. In a shell it never is: the
command could type into the shell, which runs outside the sandbox.

## On Linux

Linux can keep a file as it is but not keep one from being made. fsb removes a new
`.mcp.json` and the like as soon as it is made, and tells you afterwards. Outside a
repository it puts an empty `.git` folder there during the run, so that none can be made.

## Tools that need more

- **Installed in your home folder:** most programs there are out of reach, as they can be
  beside private files. Install them in the sandbox, or let it read their folder with
  `--read`. Homebrew, Nix, `~/.cargo/bin` and `~/.rustup` can be read already, and on Linux
  `~/.nvm/versions` too.
- **With a sandbox of their own:** on macOS that has to be off, as one cannot be inside
  another. For Codex: `--dangerously-bypass-approvals-and-sandbox`, which turns off its
  questions too.
- **That keep a login in the Keychain:** it is out of reach, so they need an API key or a
  file. Claude Code and Codex use a file by themselves.

## Limits

- Code still runs on your own machine's kernel. This contains mistakes and bad packages;
  use a VM for code you believe is malicious.
- What runs in it can send out what it can read: the project, with any secrets in it, and
  all logins in the project's home folder. It can also delete the project's files.
- On macOS it shares your machine's `localhost`. It cannot reach the servers that run when
  fsb starts, but it can reach one that you start later, and others on your network can
  reach a server that it runs. On Linux neither is so.
- On Linux it can connect to a Unix socket in any folder that it can read, such as one that a
  program of yours has in the project, or in a folder you opened with `--read`. On macOS it can
  connect to none but those you name with `--socket`, its own included.
- With `--own-terminal`, what the command does to the terminal is not undone by a second one
  in between. fsb checks at the start that nothing else runs there. It cannot see a program
  that opens the terminal later, or that reads it without being in its session: whoever
  starts fsb so has to keep that terminal for it alone. With `--join`, what a command leaves
  in the background goes on after it, and could still read that terminal: close it when fsb ends.
- What a kept hook or program of git's config uses in turn is not kept. If a hook runs
  `npm test` or another script of the project, the sandbox can change what that does.
- On Linux the exit status of a command comes from inside the sandbox, where hostile code could
  fake it. Killing one `fsb` of several ends its command only if nothing inside keeps that from
  happening. When the run ends, all of it ends, whatever is inside.
- On Linux a program cannot find out the name of its terminal, as `tty` does.
- On macOS a process can go on after the run if it hides, by leaving its session and dropping
  the variable `FSB` that fsb finds it by, or if it starts others faster than fsb can end them for
  two seconds. It is still locked in.
- There are no memory or CPU limits.
- Your SSH keys and git logins are out of reach, so push from outside.
- Look at what was written there before you run it outside the sandbox.
- Apple has deprecated `sandbox-exec`, though it still ships with macOS.

## Layout

`cli` reads the arguments and `platform` looks at the machine. From those two, `core`
decides all that a run may do, without touching anything. `backend` holds the run to that,
with a folder for each system, and `execution` starts it, waits and cleans up. A run is kept by a
process of its own, so that it can outlast the `fsb` that started it.
[ARCHITECTURE.md](ARCHITECTURE.md) has the whole design.

## Tests

`cargo test`, and `tests/linux/run.sh` for Linux from a Mac with Docker. They start real
sandboxes, each with a made-up home folder, so they do not touch your own `~/.fsb`. The one for
Linux needs a Rust target once: `rustup target add aarch64-unknown-linux-musl`, or `x86_64` on
Intel. `specs/run.sh` checks the model of how runs start and end, also in Docker.

## Releasing

Set the new version in `Cargo.toml`, run `cargo check` to have it in `Cargo.lock` too, and
merge that. Then tag it on `main`, with that version in place of `X.Y.Z`:

    git tag vX.Y.Z
    git push origin vX.Y.Z

GitHub tests fsb on macOS and Linux, on Intel and ARM, and publishes the four packages
with their checksums if all pass. Nothing else is built or tested there, so run the tests on
both systems before you tag.
