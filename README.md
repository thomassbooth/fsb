# fsb

A light runtime for the coding agents you already use. It starts an agent, or any
other command, limits what it can reach, and cleans up after it. There is no VM and
no background service. It uses what the system has: Seatbelt on macOS, and on Linux
bubblewrap and Landlock.

    cargo install --git https://github.com/thomassbooth/fsb
    cd my-project
    fsb claude            # or any other agent
    fsb -- npm test       # or any other command

Without Rust, unpack a [release](https://github.com/thomassbooth/fsb/releases) into a
folder on your `PATH`: `darwin` is macOS, `aarch64` is Apple silicon and other ARM.

    curl -L https://github.com/thomassbooth/fsb/releases/latest/download/fsb-aarch64-apple-darwin.tar.gz | tar -xz

It gets this project and the internet, and nothing else of yours.

- **Files:** it can change the project it is started in: the whole git repository, or
  the folder outside one. It can read system tools, Homebrew, Nix and Rust toolchains.
  The rest of your files, keys and the Keychain are out of reach.
- **Kept as they are:** git's hooks and config, and settings that other programs act
  on, such as `.vscode`, `.envrc`, `.mcp.json` and `.claude/settings.json`.
- **Internet:** open. It can run servers of its own, but not reach those that were
  already running on your machine. Their port numbers are closed for other machines too,
  except 22, 80 and 443: fsb says so if one of yours is on those.
- **Environment:** only basics such as `PATH` and `TERM` are passed in.
- **Home:** each agent has one of its own in `~/.fsb/homes`, so you log in once.
  One that fsb does not know gets its own with `--agent NAME`.
- **Afterwards:** whatever it left running is stopped.

For a model on your own machine, open its port, such as Ollama's:

    fsb --local 11434 opencode

`--local` without a port opens all servers on your machine. `--read PATH` and `--env NAME`
let it read one path or environment variable more. For something stricter:

- `--clone` works in a clone, and brings changes back as a branch, `fsb/<id>`. Your
  uncommitted changes are not in it.
- `--only-listed` allows only HTTPS to package registries, GitHub and the agent's own
  service, and `--allow DOMAIN` adds one. fsb names what it blocked. OpenCode needs
  `fsb --only-listed --local opencode --standalone` then.

## Linux

It needs the package `bubblewrap`, and Linux 6.7 or later unless you use `--only-listed`.
Some systems, such as Ubuntu, keep programs from making user namespaces: fsb says so,
and an AppArmor profile for `bwrap` allows it:

    sudo cp packaging/apparmor-bwrap /etc/apparmor.d/bwrap
    sudo apparmor_parser -r /etc/apparmor.d/bwrap

Linux can keep a file as it is but not keep one from being made. fsb removes a new
`.mcp.json` and the like as soon as it is made, and tells you afterwards.

## Codex

On macOS, Codex's own sandbox has to be off, as one cannot be inside another:
`--dangerously-bypass-approvals-and-sandbox`. That turns off its questions too.

## Limits

- Code still runs on your own machine's kernel. This contains mistakes and bad packages;
  use a VM for code you believe is malicious.
- An agent that is tricked can send out what it can read: the project, with any secrets
  in it, and the login in its own home folder. It can also delete the project's files.
- It can reach other devices on your network, and servers you start after it. On Linux,
  only TCP servers that were there before are closed to it, not UDP ones.
- There are no memory or CPU limits.
- Your SSH keys and git logins are out of reach, so push from outside.
- Look at what an agent wrote before you run it: that runs outside the sandbox.
- Apple has deprecated `sandbox-exec`, though it still ships with macOS.

## Layout

`src/isolation` applies the rules and has a part for each system. `workspace`
is where the agent works, `proxy` the way to the internet,
`terminal` and `session` its terminal and processes, `agent` what is known of each agent.

## Tests

`cargo test`, and `tests/linux/run.sh` for Linux from a Mac with Docker.

## Releasing

Set the new version in `Cargo.toml`, run `cargo check` to have it in `Cargo.lock` too, and
merge that. Then tag it on `main`:

    git tag v0.1.0
    git push origin v0.1.0

GitHub tests fsb on macOS and Linux, on Intel and ARM, and publishes the four packages
with their checksums if all pass. Every pull request is tested the same way.
