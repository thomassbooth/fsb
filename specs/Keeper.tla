------------------------------ MODULE Keeper ------------------------------
(* Commands that start, join and end in one run, with a kill at each step. *)
(* Keeper.md says which code each action stands for.                       *)
EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS Clients,     \* each fsb that the user runs, with its one command
          First,       \* the one that starts the run
          MaxKills,    \* how many of the clients and the keeper are killed
          Inside,      \* TRUE: a part of fsb inside starts the commands (Linux)
                       \* FALSE: each client starts its own (macOS)
          Gate,        \* a command waits until it is known
          WatchFirst,  \* the watchdog knows of a command before it is let go
          CountEarly,  \* a join holds the run from when it is let in
          Heeds,       \* the keeper looks at who waits while git runs at the end
          Limited      \* and gives git only so much time

VARIABLES keeper,  \* "up", "ending", "saving" (git runs in the clone), "done" or "dead"
          dog,     \* the watchdog "waits" for the keeper's death, or is "done"
          cl,      \* per client, how far it is
          proc,    \* per client, its command
          left,    \* something of a command went on in a session of its own
          msg,     \* per client, what the keeper has not read yet
          reply,   \* per client, what it or its command has not read yet
          member,  \* whom the keeper counts
          watched, \* whom the watchdog knows
          orders,  \* what the part inside has not read yet
          ended,   \* whose end the part inside has told and the keeper not read
          over,    \* whom the keeper has told that its command has ended
          told,    \* whom it has told that all is done, before the run ended
          git,     \* git at the end: "none", "runs" or "dead". What it runs is hostile
          signal,  \* someone who waits for that has passed on a signal
          kills

vars == <<keeper, dog, cl, proc, left, msg, reply, member, watched, orders, ended, over, told,
          git, signal, kills>>
late == <<told, git, signal>>

Gone == keeper \in {"ending", "saving", "done", "dead"}  \* takes no one any more
Running(c) == proc[c] = "runs"

Init ==
    /\ keeper = "up" /\ dog = "waits" /\ left = FALSE /\ orders = <<>> /\ kills = 0
    /\ cl = [c \in Clients |-> IF c = First THEN "asks" ELSE "off"]
    /\ msg = [c \in Clients |-> IF c = First THEN "join" ELSE "none"]
    /\ member = {First}
    /\ proc = [c \in Clients |-> "none"]
    /\ reply = [c \in Clients |-> "none"]
    /\ watched = {} /\ ended = {} /\ over = {}
    /\ told = {} /\ git = "none" /\ signal = FALSE

(* ---- What people, programs and mishaps do ---- *)

Ask(c) ==
    /\ cl[c] = "off"
    /\ IF Gone THEN cl' = [cl EXCEPT ![c] = "refused"] /\ UNCHANGED msg
       ELSE cl' = [cl EXCEPT ![c] = "asks"] /\ msg' = [msg EXCEPT ![c] = "join"]
    /\ UNCHANGED <<keeper, dog, proc, left, reply, member, watched, orders, ended, over, late, kills>>

CommandEnds(c) ==
    /\ Running(c)
    /\ proc' = [proc EXCEPT ![c] = "dead"]
    /\ left' \in {left, TRUE}
    /\ ended' = IF Inside THEN ended \cup {c} ELSE ended
    /\ UNCHANGED <<keeper, dog, cl, msg, reply, member, watched, orders, over, late, kills>>

KillClient(c) ==
    /\ kills < MaxKills /\ cl[c] \in {"asks", "waits", "ends", "over"}
    /\ kills' = kills + 1 /\ cl' = [cl EXCEPT ![c] = "gone"]
    /\ UNCHANGED <<keeper, dog, proc, left, msg, reply, member, watched, orders, ended, over, late>>

KillKeeper ==
    /\ kills < MaxKills /\ keeper \in {"up", "ending", "saving"}
    /\ kills' = kills + 1 /\ keeper' = "dead"
    /\ UNCHANGED <<dog, cl, proc, left, msg, reply, member, watched, orders, ended, over, late>>

(* ---- The client, and its command until that is let go ---- *)

(* Its end of the connection was closed with no answer. *)
NotTaken(c) ==
    /\ cl[c] = "asks" /\ reply[c] = "none" /\ Gone
    /\ cl' = [cl EXCEPT ![c] = "refused"]
    /\ UNCHANGED <<keeper, dog, proc, left, msg, reply, member, watched, orders, ended, over, late, kills>>

Taken(c) ==
    /\ cl[c] = "asks" /\ reply[c] = "yes"
    /\ cl' = [cl EXCEPT ![c] = "waits"] /\ reply' = [reply EXCEPT ![c] = "none"]
    /\ proc' = IF Inside THEN proc ELSE [proc EXCEPT ![c] = "forked"]
    /\ UNCHANGED <<keeper, dog, left, msg, member, watched, orders, ended, over, late, kills>>

(* The command says which session it is in, and waits for a word. *)
SaysWho(c) ==
    /\ proc[c] = "forked"
    /\ IF keeper \in {"done", "dead"} THEN proc' = [proc EXCEPT ![c] = "dead"] /\ UNCHANGED msg
       ELSE /\ proc' = [proc EXCEPT ![c] = IF Gate THEN "held" ELSE "runs"]
            /\ msg' = [msg EXCEPT ![c] = "session"]
    /\ UNCHANGED <<keeper, dog, cl, left, reply, member, watched, orders, ended, over, late, kills>>

LetGo(c) ==
    /\ proc[c] = "held"
    /\ \/ reply[c] = "go" /\ proc' = [proc EXCEPT ![c] = "runs"]
       \/ reply[c] # "go" /\ keeper \in {"done", "dead"} /\ proc' = [proc EXCEPT ![c] = "dead"]
    /\ reply' = [reply EXCEPT ![c] = "none"]
    /\ UNCHANGED <<keeper, dog, cl, left, msg, member, watched, orders, ended, over, late, kills>>

(* On macOS the client sees the end of its command, and says so. *)
SaysEnd(c) ==
    /\ ~Inside /\ cl[c] = "waits" /\ proc[c] = "dead"
    /\ cl' = [cl EXCEPT ![c] = "ends"] /\ msg' = [msg EXCEPT ![c] = "end"]
    /\ UNCHANGED <<keeper, dog, proc, left, reply, member, watched, orders, ended, over, late, kills>>

HearsEnd(c) ==
    /\ \/ cl[c] = "ends"
       \/ Inside /\ cl[c] = "waits"
    /\ c \in over \/ keeper \in {"done", "dead"}
    /\ cl' = [cl EXCEPT ![c] = "over"]
    /\ UNCHANGED <<keeper, dog, proc, left, msg, reply, member, watched, orders, ended, over, late, kills>>

HearsDone(c) ==
    /\ cl[c] = "over" /\ (c \in told \/ keeper \in {"done", "dead"})
    /\ cl' = [cl EXCEPT ![c] = "done"]
    /\ UNCHANGED <<keeper, dog, proc, left, msg, reply, member, watched, orders, ended, over, late, kills>>

(* ---- The keeper, which does one thing at a time ---- *)

Holds(c) == IF CountEarly THEN member \cup {c} ELSE member

Without(c) ==
    /\ member' = member \ {c}
    /\ keeper' = IF member \subseteq {c} THEN "ending" ELSE keeper

TakeJoin(c) ==
    /\ keeper = "up" /\ msg[c] = "join"
    /\ msg' = [msg EXCEPT ![c] = "none"] /\ reply' = [reply EXCEPT ![c] = "yes"]
    /\ member' = Holds(c)
    /\ orders' = IF Inside THEN Append(orders, <<"start", c>>) ELSE orders
    /\ UNCHANGED <<keeper, dog, cl, proc, left, watched, ended, over, late, kills>>

(* Telling the watchdog and letting the command go are two steps. *)
TakeSession(c) ==
    /\ keeper = "up" /\ msg[c] = "session"
    /\ msg' = [msg EXCEPT ![c] = "half"] /\ member' = member \cup {c}
    /\ IF WatchFirst THEN watched' = watched \cup {c} /\ UNCHANGED reply
       ELSE reply' = [reply EXCEPT ![c] = "go"] /\ UNCHANGED watched
    /\ UNCHANGED <<keeper, dog, cl, proc, left, orders, ended, over, late, kills>>

TakeSession2(c) ==
    /\ keeper = "up" /\ msg[c] = "half"
    /\ msg' = [msg EXCEPT ![c] = "none"]
    /\ IF WatchFirst THEN reply' = [reply EXCEPT ![c] = "go"] /\ UNCHANGED watched
       ELSE watched' = watched \cup {c} /\ UNCHANGED reply
    /\ UNCHANGED <<keeper, dog, cl, proc, left, member, orders, ended, over, late, kills>>

TakeEnd(c) ==
    /\ keeper = "up" /\ c \in member
    /\ IF Inside THEN c \in ended ELSE msg[c] = "end"
    /\ msg' = [msg EXCEPT ![c] = "none"] /\ over' = over \cup {c}
    /\ watched' = watched \ {c}
    /\ Without(c)
    /\ told' = IF member \subseteq {c} THEN told ELSE told \cup {c}
    /\ UNCHANGED <<dog, cl, proc, left, reply, orders, ended, git, signal, kills>>

(* The client was killed. While its command is held, that has the connection too. *)
TakeLoss(c) ==
    /\ keeper = "up" /\ c \in member /\ cl[c] = "gone" /\ msg[c] = "none"
    /\ proc[c] \notin {"forked", "held"}
    /\ proc' = IF Inside THEN proc ELSE [proc EXCEPT ![c] = IF @ = "runs" THEN "dead" ELSE @]
    /\ orders' = IF Inside THEN Append(orders, <<"end", c>>) ELSE orders
    /\ watched' = watched \ {c}
    /\ Without(c)
    /\ UNCHANGED <<dog, cl, left, msg, reply, ended, over, late, kills>>

(* Ends all that the run has: on Linux its namespace goes, with all in it. *)
Swept == [c \in Clients |-> IF Running(c) THEN "dead" ELSE proc[c]]
Finish ==
    /\ keeper = "ending"
    /\ \/ keeper' = "done" /\ dog' = "done" /\ UNCHANGED git
       \/ keeper' = "saving" /\ git' = "runs" /\ UNCHANGED dog  \* with --clone
    /\ proc' = Swept /\ left' = FALSE /\ orders' = <<>>
    /\ UNCHANGED <<cl, msg, reply, member, watched, ended, over, told, signal, kills>>

(* Git runs what the config in the clone names, so it ends only if that wants to. *)
GitEnds ==
    /\ git = "runs" /\ git' = "dead"
    /\ UNCHANGED <<keeper, dog, cl, proc, left, msg, reply, member, watched, orders, ended, over, told, signal, kills>>

Signal(c) ==
    /\ cl[c] = "over" /\ c \notin told /\ keeper = "saving" /\ ~signal
    /\ signal' = TRUE
    /\ UNCHANGED <<keeper, dog, cl, proc, left, msg, reply, member, watched, orders, ended, over, told, git, kills>>

Waits(c) == c \in over \ told /\ cl[c] # "gone"

Heed ==
    /\ Heeds /\ keeper = "saving" /\ git = "runs"
    /\ signal \/ ~\E c \in Clients : Waits(c)
    /\ git' = "dead"
    /\ UNCHANGED <<keeper, dog, cl, proc, left, msg, reply, member, watched, orders, ended, over, told, signal, kills>>

TooLong ==
    /\ Limited /\ keeper = "saving" /\ git = "runs"
    /\ git' = "dead"
    /\ UNCHANGED <<keeper, dog, cl, proc, left, msg, reply, member, watched, orders, ended, over, told, signal, kills>>

Saved ==
    /\ keeper = "saving" /\ git = "dead"
    /\ keeper' = "done" /\ dog' = "done"
    /\ UNCHANGED <<cl, proc, left, msg, reply, member, watched, orders, ended, over, late, kills>>

(* ---- The watchdog. A hostile command hides its marker, so its session counts. ---- *)
Sweep ==
    /\ keeper = "dead" /\ dog = "waits"
    /\ dog' = "done" /\ left' = FALSE /\ orders' = <<>>
    /\ proc' = [c \in Clients |->
         IF proc[c] \in {"runs", "held"} /\ (Inside \/ c \in watched) THEN "dead" ELSE proc[c]]
    /\ git' = IF git = "runs" THEN "dead" ELSE git
    /\ UNCHANGED <<keeper, cl, msg, reply, member, watched, ended, over, told, signal, kills>>

(* ---- The part of fsb inside, on Linux ---- *)
Obey ==
    /\ orders # <<>> /\ dog = "waits"
    /\ orders' = Tail(orders)
    /\ LET c == Head(orders)[2] IN
         proc' = [proc EXCEPT ![c] =
           IF Head(orders)[1] = "start" THEN "runs" ELSE IF @ = "runs" THEN "dead" ELSE @]
    /\ UNCHANGED <<keeper, dog, cl, left, msg, reply, member, watched, ended, over, late, kills>>

(* What happens by itself, without a clock. *)
Soon ==
    \/ Finish \/ Sweep \/ Obey \/ Heed \/ Saved
    \/ \E c \in Clients :
         \/ NotTaken(c) \/ Taken(c) \/ SaysWho(c) \/ LetGo(c) \/ SaysEnd(c) \/ HearsEnd(c)
         \/ HearsDone(c)
         \/ TakeJoin(c) \/ TakeSession(c) \/ TakeSession2(c) \/ TakeEnd(c) \/ TakeLoss(c)

System == Soon \/ TooLong

Next ==
    \/ System \/ KillKeeper \/ GitEnds
    \/ \E c \in Clients : Ask(c) \/ CommandEnds(c) \/ KillClient(c) \/ Signal(c)

Spec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
TypeOK ==
    /\ keeper \in {"up", "ending", "saving", "done", "dead"} /\ dog \in {"waits", "done"}
    /\ cl \in [Clients -> {"off", "asks", "waits", "ends", "over", "done", "refused", "gone"}]
    /\ proc \in [Clients -> {"none", "forked", "held", "runs", "dead"}]
    /\ member \subseteq Clients /\ watched \subseteq Clients /\ kills \in 0..MaxKills
    /\ told \subseteq over /\ git \in {"none", "runs", "dead"} /\ signal \in BOOLEAN

(* The keeper never ends a run that someone is still in, or was just let into. *)
NotUnderAnyone ==
    keeper \in {"ending", "saving", "done"} =>
      \A c \in Clients : cl[c] = "waits" => proc[c] \notin {"forked", "held", "runs"}

Quiet == ~ENABLED System

(* Once the run is over, however it came to that, nothing of it goes on. *)
NothingLeft ==
    (Quiet /\ Gone) => ~left /\ git # "runs" /\ \A c \in Clients : proc[c] \in {"none", "dead"}

(* A command goes on only with its own fsb there, and a keeper. *)
AllSupervised ==
    Quiet => \A c \in Clients : Running(c) => cl[c] = "waits" /\ keeper = "up"

(* Git goes on at the end only for someone who waits for it, and has not asked to stop. *)
GitHasItsFsb ==
    (~ENABLED Soon /\ git = "runs") => ~signal /\ \E c \in Clients : Waits(c)

(* The run ends with its last command. *)
EndsWithLast ==
    (Quiet /\ \A c \in Clients : ~Running(c)) => keeper \in {"done", "dead"}

(* Nobody waits for an answer that does not come. *)
Answered ==
    Quiet => \A c \in Clients :
      /\ cl[c] \notin {"asks", "ends", "over"}
      /\ cl[c] = "waits" => Running(c)

Symm == Permutations(Clients \ {First})

(* These have to fail: they show that the model gets there. *)
ProbeJoinOutlives == ~(Running(CHOOSE c \in Clients : c # First) /\ cl[First] = "over")
ProbeJoinAsItEnds == ~(\E c \in Clients : cl[c] = "asks" /\ keeper = "ending")
ProbeKilledHeld == ~(\E c \in Clients : cl[c] = "gone" /\ proc[c] = "held")
ProbeDeadAsItStarts == ~(\E c \in Clients : proc[c] = "held" /\ keeper = "dead" /\ c \in watched)
ProbeGoneAsGitRuns == ~(git = "runs" /\ \E c \in over : cl[c] = "gone")
ProbeSignalAsGitRuns == ~(git = "runs" /\ signal)
===========================================================================
