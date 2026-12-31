# Working on fsb

fsb runs coding agents, or any other command, so that hostile code in them can harm only
the project they were started in. It is one Rust program for macOS and Linux.

- [README.md](README.md): what fsb does today.
- [ARCHITECTURE.md](ARCHITECTURE.md): the design it is moving to. Read it before you change
  how the code is laid out, and follow its build order.

If a change departs from ARCHITECTURE.md, change that file in the same pull request and say
why. Ask before you settle one of its open questions.

## Commands

    cargo test NAME                  # the tests whose names contain NAME
    cargo test                       # all, on this system
    tests/linux/run.sh [NAME]        # on Linux, from a Mac with Docker
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings

GitHub runs the tests, the format check and clippy on macOS and Linux, on Intel and ARM.
Code for one system is not even compiled on the other, so run both when you change
something they share.

The tests start real sandboxes. On macOS one cannot be inside another, so run them outside
fsb and outside an agent's own sandbox.

## Before you call a change done

Do these without being asked, and say in your report what each one found. If you do not
have a skill, do what its line says by hand.

- **You wrote or changed tests, or code in `policy/`, `cli` or `proxy`:** use the skill
  `property-test`, then `prune-tests`. State the rule that must always hold, try every
  small input against it, plant bugs to see them caught, then drop the examples that are
  now covered.
- **You changed something where order matters**, such as `session`, `guard`, `place`, `link`,
  starting, stopping, cleanup or shared logins: use `model-check`. Try every order of
  events, with a crash at each step.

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

- New code follows the four rules in ARCHITECTURE.md: decisions are pure, code for one system
  stays at the edges, `Backend` is the only trait, and what makes something removes it.
- `libc` is the only dependency. Ask before you add another.
- Each `unsafe` block has a `// SAFETY:` comment that says why it is sound.
- Between `fork` and `exec`, call only async-signal-safe functions, unless the process has
  a single thread: no allocation and no locks.
- fsb works with any agent. What is special to one belongs with the other facts about
  agents, not in the code that runs it.

**Words**

- Comments, errors and docs are in plain, short sentences. Comments say why, not what.
- Use "-", never an em dash.
- Errors say what to do next where there is something to do.
