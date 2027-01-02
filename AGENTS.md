# Working on fsb

fsb opens a terminal, or runs a command such as a coding agent, so that hostile code in it
can harm only the project it was started in. It is one Rust program for macOS and Linux.

- [README.md](README.md): what fsb does today.
- [ARCHITECTURE.md](ARCHITECTURE.md): the design, and what is still to be built. Read it before
  you change how the code is laid out, and follow its build order.

If a change departs from ARCHITECTURE.md, change that file in the same pull request and say
why. Ask before you settle one of its open questions.

## Commands

    cargo test NAME                  # the tests whose names contain NAME
    cargo test                       # all, on this system
    tests/linux/run.sh [NAME]        # on Linux, from a Mac with Docker
    specs/run.sh                     # the model of how runs start, join and end, with Docker
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings

GitHub runs these only for a tag, so nothing checks a pull request but you: run them all
before you call it done, on macOS and Linux.
Code for one system is not even compiled on the other, so run both when you change
something they share.

The tests start real sandboxes. On macOS one cannot be inside another, so run them outside
fsb and outside an agent's own sandbox. Start fsb in a test with `Repo::fsb`, which gives
it a made-up home folder: with your own, your settings would be part of the test.

## Before you call a change done

Do these without being asked, and say in your report what each one found. If you do not
have a skill, do what its line says by hand.

- **You wrote or changed tests, or code in `core/`, `cli/` or `proxy`:** use the skill
  `property-test`, then `prune-tests`. State the rule that must always hold, try every
  small input against it, plant bugs to see them caught, then drop the examples that are
  now covered.
- **You changed something where order matters**, such as `lifecycle`, `watchdog`, `guard`,
  `keeper`, `client`, `waiting`, `room`, `inside`, `runs`, `place`, `link`, `home`, starting,
  stopping or cleanup: use `model-check`, and change `specs/` with the code it stands for. Try every
  order of events, with a crash at each step.

Load the skills again for each new piece of work: what you remember of them is not enough.

## Rules

**Security**

- What is not allowed is denied. If a rule cannot be enforced, stop with an error: never
  go on with less.
- Do not trust what the sandbox can write: paths, links, files or requests. Open paths
  without following links, and do not run git on its files outside the sandbox.
- A new security rule needs a test that tries to break it. Check that the test fails
  without the rule.
- Never weaken a rule or a test to make something work. Say what does not fit instead.
- If a guarantee is weaker on one system, write that in the README's limits.

**Code**

- New code follows the rules in ARCHITECTURE.md, and its list of what to avoid.
- `libc` is the only dependency. Ask before you add another.
- Each `unsafe` block has a `// SAFETY:` comment that says why it is sound.
- Between `fork` and `exec`, call only async-signal-safe functions, unless the process has
  a single thread: no allocation and no locks.
- fsb is a sandbox for any command. Do not add what is special to one tool.

**Words**

- Comments, errors and docs are in plain, short sentences. Comments say why, not what.
- Use "-", never an em dash.
- Errors say what to do next where there is something to do.
