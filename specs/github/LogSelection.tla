---- MODULE LogSelection ----
\* The job log on the phone, as GitHub.LogModel in
\* apps/ios/EvKit/Sources/EvKit/GitHubFlows.swift keeps it. A person picks a
\* job: a server, a pull request head, a workflow attempt. Each pick, and each
\* request for another segment of the same log, starts a generation and sends
\* a request. Requests are not cancelled; answers, successful or failed,
\* arrive in any order; each is answered in the end, if only by a timeout.
\*
\* Promise: what the log shows belongs to the selected job; once the latest
\* request is answered, it shows the segment last asked for. An answer for
\* an earlier pick never replaces it.
\*
\* Bug selects a broken guard:
\*   "none"  apply only the answer to the current key and generation
\*   "head"  apply any answer for the selected head commit
\*   "key"   apply any answer for the selected job, whatever its generation
EXTENDS Naturals
CONSTANTS Servers, Heads, Attempts, Segments, Bug, MaxGeneration
VARIABLES selected, segment, generation, pending, shown
vars == <<selected, segment, generation, pending, shown>>

Keys == Servers \X Heads \X Attempts
NoKey == <<>>
Nothing == [key |-> NoKey, seg |-> 0, ok |-> FALSE]

Init == /\ selected = NoKey /\ segment = 0 /\ generation = 0
        /\ pending = {} /\ shown = Nothing

\* pick a job: another server, a new head, or another attempt of a rerun.
Select(k) == /\ generation < MaxGeneration
             /\ selected' = k /\ segment' = 0 /\ generation' = generation + 1
             /\ pending' = pending \cup {<<k, 0, generation + 1>>}
             /\ shown' = Nothing

\* another segment of the log on screen; the old one stays meanwhile.
Page(s) == /\ selected # NoKey /\ generation < MaxGeneration
           /\ segment' = s /\ generation' = generation + 1
           /\ pending' = pending \cup {<<selected, s, generation + 1>>}
           /\ UNCHANGED <<selected, shown>>

Accepts(r) == CASE Bug = "head" -> selected # NoKey /\ r[1][2] = selected[2]
              []   Bug = "key"  -> r[1] = selected
              []   OTHER        -> r[1] = selected /\ r[3] = generation

\* an answer arrives, late or not: a segment, or a failure to get one.
Answer(r, ok) == /\ r \in pending /\ pending' = pending \ {r}
                 /\ shown' = IF Accepts(r) THEN [key |-> r[1], seg |-> r[2], ok |-> ok]
                             ELSE shown
                 /\ UNCHANGED <<selected, segment, generation>>

Next == \/ \E k \in Keys : Select(k)
        \/ \E s \in Segments : Page(s)
        \/ \E r \in pending, ok \in BOOLEAN : Answer(r, ok)

Spec == Init /\ [][Next]_vars

Answered == ~\E r \in pending : r[3] = generation

Safe == /\ (shown.key = NoKey \/ shown.key = selected)
        /\ (shown.key # NoKey /\ Answered => shown.seg = segment)
====
