# fsb

A light runtime for the coding agents you already use. It starts an agent, or any
other command, limits what it can reach, and cleans up after it. There is no VM and
no background service. It uses what the system has: Seatbelt on macOS, and on Linux
bubblewrap and Landlock.

    cd my-project
    fsb claude            # or any other agent
    fsb -- npm test       # or any other command
    fsb --dry-run claude  # shows what it would be allowed, without running it

## Install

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

It needs Linux 6.7 or later, which `uname -r` shows. On an older one, such as Debian 12's,
use `fsb --only-listed`. Before 6.12, that is also needed on a desktop: fsb says so and does
not start otherwise, as an agent could reach the display and read what you type.

### With Rust

    cargo install --git https://github.com/thomassbooth/fsb

On Linux, steps 1 and 3 are needed too.

### Update or remove

To update, install it again. To remove it, delete `/usr/local/bin/fsb`, or run
`cargo uninstall fsb` if you installed it with Rust. The agents' home folders and logins, and
your setup for them, are in `~/.fsb`.

## What an agent can reach

It gets this project and the internet, and nothing else of yours.

- **Files:** it can change the project it is started in: the whole git repository, or
  the folder outside one. It can read system tools, Homebrew, Nix and Rust toolchains,
  and the few files in `/etc` that common tools need. On Linux it can read an app in `/opt`
  only if that is on your `PATH`, or is what you run. The rest of your files, keys and the
  Keychain are out of reach.
- **Kept as they are:** git's hooks and config, and settings that other programs act
  on, such as `.vscode`, `.envrc`, `.mcp.json` and `.claude/settings.json`.
- **New repositories:** outside a git repository the agent cannot make one there, as your
  own git would obey its config. If you want one, run `git init` before fsb. It can make
  them in folders of the project, and fsb names those afterwards: look at their
  `.git/config` and `.git/hooks` before you use git there.
- **Internet:** open. It can run servers of its own, but not reach those that were
  already running on your machine. Their port numbers are closed for other machines too,
  except 22, 80 and 443: fsb says so if one of yours is on those.
- **Environment:** only basics such as `PATH` and `TERM` are passed in.
- **Home:** each agent has one of its own in each project, so a bad skill in one does not
  run in another. The worktrees of a repository share theirs. You sign in to Claude once,
  as its login is shared, and to other agents once for each project. An agent that fsb
  does not know gets a home with `--agent NAME`.
- **Afterwards:** whatever it left running is stopped.

### Your own settings and skills

A new home is empty. What you want in all of them goes in `~/.fsb/setup/<agent>`, laid out
like a home folder. Agents cannot reach that. For Claude:

    mkdir -p ~/.fsb/setup/claude/.claude
    cp -RL ~/.claude/settings.json ~/.claude/skills ~/.fsb/setup/claude/.claude/

fsb copies it into the home at each run, over what is there, and removes from the home what
you have removed from the setup. Copy only what you trust and every project may read. Do
not copy all of `~/.claude`: your conversations from all projects are in it.

### Allow more, or less

For a model on your own machine, open its port, such as Ollama's:

    fsb --local 11434 opencode

`--local` without a port opens all servers on your machine. `--read PATH` and `--env NAME`
let it read one path or environment variable more. For something stricter:

- `--clone` works in a clone, and brings changes back as a branch, `fsb/<id>`. Your
  uncommitted changes are not in it.
- `--only-listed` allows only HTTPS to package registries, GitHub and the agent's own
  service, and `--allow DOMAIN` adds one. fsb names what it blocked. OpenCode needs
  `fsb --only-listed --local opencode --standalone` then.

## On Linux

Linux can keep a file as it is but not keep one from being made. fsb removes a new
`.mcp.json` and the like as soon as it is made, and tells you afterwards. Outside a
repository it puts an empty `.git` folder there during the run, so that none can be made.

## Codex

On macOS, Codex's own sandbox has to be off, as one cannot be inside another:
`--dangerously-bypass-approvals-and-sandbox`. That turns off its questions too.

## Limits

- Code still runs on your own machine's kernel. This contains mistakes and bad packages;
  use a VM for code you believe is malicious.
- An agent that is tricked can send out what it can read: the project, with any secrets
  in it, and the login in its own home folder. It can also delete the project's files.
- It can put another account's login in the place of yours, and fsb cannot tell that from
  a renewed one. Your other projects would then send their work to that account.
- It can reach other devices on your network, and servers you start after it. On Linux,
  only TCP servers that were there before are closed to it, not UDP ones.
- There are no memory or CPU limits.
- Your SSH keys and git logins are out of reach, so push from outside.
- Look at what an agent wrote before you run it: that runs outside the sandbox.
- Apple has deprecated `sandbox-exec`, though it still ships with macOS.

## Layout

`cli` reads the arguments and `platform` looks at the machine. From those two, `core`
decides all that a run may do, without touching anything. `backend` holds the run to that,
with a folder for each system, and `execution` starts it, waits and cleans up.
[ARCHITECTURE.md](ARCHITECTURE.md) has the whole design.

## Tests

`cargo test`, and `tests/linux/run.sh` for Linux from a Mac with Docker.

## Releasing

Set the new version in `Cargo.toml`, run `cargo check` to have it in `Cargo.lock` too, and
merge that. Then tag it on `main`:

    git tag v0.1.0
    git push origin v0.1.0

GitHub tests fsb on macOS and Linux, on Intel and ARM, and publishes the four packages
with their checksums if all pass. Nothing else is built or tested there, so run the tests on
both systems before you tag.
