---- MODULE DraftAck ----
\* A draft on the phone and the write it sends, as GitHub.Draft in
\* apps/ios/EvKit/Sources/EvKit/GitHubFlows.swift and Drafts in
\* apps/ios/EvMobile/GitHub/WriteSheet.swift keep it. The person types
\* revisions; Send makes a write with a new id for the current revision, or,
\* while one is pending or unknown, returns that write with its id. A new
\* write is kept on disk before it is sent, and a save can fail. A reply can
\* be lost (the write stays pending and is sent again under its id) or report
\* the outcome unknown. The app can stop at any time; a relaunch has only
\* what is on disk. Only the person abandons an unknown write. The server's
\* dedupe by id is GitHubWrite's subject.
\*
\* Promise: a confirmation clears the draft only when nothing was typed since
\* that write was made; no new write id is made while an earlier write may
\* still be applied, unless the person abandoned it.
\*
\* Bug: "none"; "clear" clears on any confirmation; "fresh" makes a new id
\* on every Send; "unsaved" sends a write whose save failed (found by
\* independent review).
EXTENDS Naturals
CONSTANTS Bug, MaxRevision, MaxIds
\* outcome is what the app holds in memory; stored is what its file holds
\* of the write in flight; live says an earlier write may have been applied
\* and no answer settled it.
VARIABLES revision, cleared, submitted, outcome, ids, overlap, stored, live
vars == <<revision, cleared, submitted, outcome, ids, overlap, stored, live>>

Init == /\ revision = 1 /\ cleared = FALSE /\ submitted = 0
        /\ outcome = "none" /\ ids = 0 /\ overlap = FALSE
        /\ stored = "none" /\ live = FALSE

Edit == /\ ~cleared /\ revision < MaxRevision
        /\ revision' = revision + 1
        /\ UNCHANGED <<cleared, submitted, outcome, ids, overlap, stored, live>>

\* a pending or unknown write is sent again under its id; otherwise a new
\* id is made for the revision, to be kept before it leaves.
Send == /\ ~cleared /\ ids < MaxIds /\ outcome # "saving"
        /\ IF outcome \in {"pending", "unknown"} /\ Bug # "fresh"
           THEN UNCHANGED <<submitted, outcome, ids, overlap>>
           ELSE /\ submitted' = revision /\ outcome' = "saving" /\ ids' = ids + 1
                /\ overlap' = (overlap \/ live)
        /\ UNCHANGED <<revision, cleared, stored, live>>

\* the new id is saved, or the save fails: then nothing is sent and the
\* draft is editable again.
Save == /\ outcome = "saving"
        /\ \/ /\ stored' = "pending" /\ outcome' = "pending"
           \/ /\ outcome' = IF Bug = "unsaved" THEN "pending" ELSE "none"
              /\ UNCHANGED stored
        /\ UNCHANGED <<revision, cleared, submitted, ids, overlap, live>>

\* the write in flight is sent and the server answers, possibly after more
\* typing, or the reply is lost and the write may have been applied.
Reply == /\ outcome = "pending"
         /\ \/ /\ outcome' = "applied" /\ stored' = "none" /\ live' = FALSE
               /\ cleared' = (Bug = "clear" \/ revision = submitted)
            \/ /\ outcome' = "unknown" /\ stored' = "unknown" /\ live' = TRUE
               /\ UNCHANGED cleared
            \/ /\ outcome' = "rejected" /\ stored' = "none" /\ live' = FALSE
               /\ UNCHANGED cleared
            \/ /\ live' = TRUE /\ UNCHANGED <<outcome, stored, cleared>>
         /\ UNCHANGED <<revision, submitted, ids, overlap>>

\* the person gives up on an unknown write, after a warning.
Abandon == /\ outcome = "unknown"
           /\ outcome' = "none" /\ stored' = "none" /\ live' = FALSE
           /\ UNCHANGED <<revision, cleared, submitted, ids, overlap>>

\* the app stops and starts again with what its file holds.
Relaunch == /\ outcome' = stored
            /\ UNCHANGED <<revision, cleared, submitted, ids, overlap, stored, live>>

Next == Edit \/ Send \/ Save \/ Reply \/ Abandon \/ Relaunch

Spec == Init /\ [][Next]_vars

Safe == /\ (cleared => revision = submitted)
        /\ ~overlap
====
