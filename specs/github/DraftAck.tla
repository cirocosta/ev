---- MODULE DraftAck ----
\* A draft on the phone and the write it sends, as GitHub.Draft in
\* apps/ios/EvKit/Sources/EvKit/GitHubFlows.swift keeps it. The person types
\* revisions; Send makes a write with a new id for the current revision, or,
\* while one is pending or unknown, returns that write with its id. A reply
\* can be lost (the write stays pending and is sent again under its id) or
\* report the outcome unknown. Only the person abandons an unknown write.
\* The server's dedupe by id is GitHubWrite's subject.
\*
\* Promise: a confirmation clears the draft only when nothing was typed since
\* that write was made; no new write id is made while an earlier write may
\* still be applied, unless the person abandoned it.
\*
\* Bug: "none"; "clear" clears on any confirmation; "fresh" makes a new id
\* on every Send.
EXTENDS Naturals
CONSTANTS Bug, MaxRevision, MaxIds
VARIABLES revision, cleared, submitted, outcome, ids, overlap
vars == <<revision, cleared, submitted, outcome, ids, overlap>>

Init == /\ revision = 1 /\ cleared = FALSE /\ submitted = 0
        /\ outcome = "none" /\ ids = 0 /\ overlap = FALSE

Edit == /\ ~cleared /\ revision < MaxRevision
        /\ revision' = revision + 1
        /\ UNCHANGED <<cleared, submitted, outcome, ids, overlap>>

Send == /\ ~cleared /\ ids < MaxIds
        /\ IF outcome \in {"pending", "unknown"} /\ Bug # "fresh"
           THEN UNCHANGED <<submitted, outcome, ids, overlap>>
           ELSE /\ submitted' = revision /\ outcome' = "pending" /\ ids' = ids + 1
                /\ overlap' = (overlap \/ outcome \in {"pending", "unknown"})
        /\ UNCHANGED <<revision, cleared>>

\* the server answers for the write in flight, possibly after more typing.
Reply == /\ outcome = "pending"
         /\ \/ /\ outcome' = "applied"
               /\ cleared' = (Bug = "clear" \/ revision = submitted)
            \/ /\ outcome' = "unknown" /\ UNCHANGED cleared
            \/ /\ outcome' = "rejected" /\ UNCHANGED cleared
         /\ UNCHANGED <<revision, submitted, ids, overlap>>

\* the person gives up on an unknown write, after a warning.
Abandon == /\ outcome = "unknown"
           /\ outcome' = "none"
           /\ UNCHANGED <<revision, cleared, submitted, ids, overlap>>

Next == Edit \/ Send \/ Reply \/ Abandon

Spec == Init /\ [][Next]_vars

Safe == /\ (cleared => revision = submitted)
        /\ ~overlap
====
