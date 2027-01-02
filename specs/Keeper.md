# Keeper: does a command ever go on with nobody to end it?

Commands that start, join and end in one run, while any fsb or the keeper is killed at any step.
Several processes take part, so no test of one reaches it.

| Action | Code | One step because |
| --- | --- | --- |
| `Ask` | `execution/runs.rs` `find`, `client.rs` `run` | merges the connection and the request: until both are read, the keeper does nothing for it |
| `NotTaken`, `Taken` | `client.rs` `run`, after `wire.receive` | one answer, or the end of the connection |
| `SaysWho`, `LetGo` | `wire.rs` `ask_to_go`, in the command's process before it becomes the command | one write, then one read |
| `SaysEnd`, `HearsEnd` | `client.rs` `start_here`, `follow` | one write, one read |
| `TakeJoin` | `keeper.rs` `let_in` | the keeper has one thread, and does one thing at a time. What it hears in the same round as the end of the last one is left alone (`turn`) |
| `TakeSession`, `TakeSession2` | `keeper.rs` `attend`, `Kind::Session` | two writes, first to the watchdog, then to the command |
| `TakeEnd` | `keeper.rs` `attend` with `Kind::End` (macOS), `hear` (Linux), then `part` | the same one thread |
| `TakeLoss` | `keeper.rs` `lose` | the same. On macOS the connection ends only once the command's process has let go of it too |
| `HearsDone` | `client.rs` `run`, the last loop | one read, or the end of the connection |
| `Finish` | `keeper.rs` `serve`, after the loop, to where `lifecycle.rs` `import` starts git | nobody is let in any more, so what is in between shows to no one. The marker finds git in the moment before the watchdog hears of its session |
| `GitEnds` | git in the clone, and what its config names there | all of the calls of git are one here, as each is waited for in the same way |
| `Signal`, `Heed`, `TooLong` | `waiting.rs` `wait`, then `lifecycle.rs` `sandboxed_git`, which ends all that is left | one poll, and after it nothing but the end |
| `Saved` | `lifecycle.rs` `finish`, after `import` | as `Finish` |
| `Sweep` | `watchdog.rs` `watch`, after the pipe has ended. On Linux also bubblewrap's `--die-with-parent` | the helper does nothing else |
| `Obey` | `backend/linux/inside.rs` `inside` | one thread reads the orders, in turn |

`Inside` is TRUE for Linux, where a part of fsb inside starts the commands, and FALSE for macOS,
where each fsb starts its own. The other five are what makes it work, and the code has all of them:

- `Gate`: a command waits until the keeper knows its session (`KeeperNoGate` fails without).
- `WatchFirst`: the watchdog hears of it before it goes on (`KeeperWatchLate` fails without).
- `CountEarly`: a join holds the run from when it is let in (`KeeperCountLate` fails without).
- `Heeds`: while git runs at the end, the keeper looks at who waits for it (`KeeperNoHeed` fails
  without).
- `Limited`: and gives git only so much time (`KeeperNoLimit` fails without).

Left out: what a name leads to (`runs.rs` tries each order of that on the real code), a part inside
that no longer obeys (`tests/joining.rs` stops and kills it), a process that hides on macOS by
leaving its session and dropping its marker, the time before the run is ready, and a terminal that
is closed: the client then does only what is here already, a signal and its own end.

`specs/run.sh` runs all of them in a container, as it needs Java, in a minute. The first line of
each `.cfg` says what has to come of it. The `Probe` ones have to fail too: they show that the model
gets to a join that outlives the first command, one that comes as the run ends, a kill while a
command waits, and a kill and a signal while git runs at the end.
