---- MODULE DraftAck ----
\* A draft on the phone and the write it sends, as GitHub.Draft in
\* apps/ios/EvKit/Sources/EvKit/GitHubFlows.swift and Drafts in
\* apps/ios/EvMobile/GitHub/WriteSheet.swift keep it. The person types
\* revisions; Send makes a write with a new id for the current revision, or,
\* while one is pending or unknown, returns that write with its id. A new
\* write is kept on disk before it is sent, and a save can fail. A reply can
\* be lost (the write stays pending and is sent again under its id) or report
\* the outcome unknown. The app can stop at any time; a relaunch has only
\* what is on disk. Only the person abandons an unknown write. The app can
\* also settle an unknown write by looking up its id. Those GET receipts
\* are outside this model of POST retries. GitHubWrite checks server dedupe.
\*
\* Promise: a confirmation clears the draft only when nothing was typed since
\* that write was made; no new write id is made while an earlier write may
\* still be applied, unless the person abandoned it.
\*
\* Bug: "none"; "clear" clears on any confirmation; "fresh" makes a new id
\* on every Send; "unsaved" sends a write whose save failed (found by
\* independent review); "lateRefusal" lets a refused retry forget an earlier POST.
EXTENDS Naturals
CONSTANTS Bug, MaxRevision, MaxIds
\* outcome is what the app holds in memory; stored is what its file holds
\* of the write in flight; live says an earlier write may have been applied
\* and no answer settled it.
VARIABLES revision, cleared, submitted, outcome, ids, overlap, stored, live,
          wire, retried
vars == <<revision, cleared, submitted, outcome, ids, overlap, stored, live, wire, retried>>

Init == /\ revision = 1 /\ cleared = FALSE /\ submitted = 0
        /\ outcome = "none" /\ ids = 0 /\ overlap = FALSE
        /\ stored = "none" /\ live = FALSE /\ wire = {} /\ retried = FALSE

Edit == /\ ~cleared /\ revision < MaxRevision
        /\ revision' = revision + 1
        /\ UNCHANGED <<cleared, submitted, outcome, ids, overlap, stored, live, wire, retried>>

\* An existing pending write is saved as retried before its repeated POST.
\* A failed retry save emits no request and can stutter. Equal repeated
\* attempts collapse to one representative request with the same key.
Send == /\ ~cleared /\ outcome # "saving" /\ outcome # "unknown"
        /\ IF outcome = "pending" /\ Bug # "fresh"
           THEN /\ wire' = wire \cup {"retry"} /\ retried' = TRUE
                /\ UNCHANGED <<submitted, outcome, ids, overlap>>
           ELSE /\ ids < MaxIds
                /\ submitted' = revision /\ outcome' = "saving" /\ ids' = ids + 1
                /\ overlap' = (overlap \/ live \/ wire # {})
                /\ wire' = {} /\ retried' = FALSE
        /\ UNCHANGED <<revision, cleared, stored, live>>

Save == /\ outcome = "saving"
        /\ \/ /\ stored' = "pending" /\ outcome' = "pending" /\ wire' = {"first"}
            \/ /\ outcome' = IF Bug = "unsaved" THEN "pending" ELSE "none"
               /\ wire' = IF Bug = "unsaved" THEN {"first"} ELSE {}
               /\ UNCHANGED stored
        /\ UNCHANGED <<revision, cleared, submitted, ids, overlap, live, retried>>

\* A matching operation status talks about the write itself. A lost reply
\* may leave a real GitHub effect. An outer refusal (e.g. expired local
\* credentials) describes only that attempt, before operation-id lookup.
Reply(r) == /\ outcome = "pending" /\ r \in wire
            /\ \/ /\ outcome' = "applied" /\ stored' = "none" /\ live' = FALSE
                  /\ cleared' = (Bug = "clear" \/ revision = submitted) /\ wire' = {}
               \/ /\ outcome' = "unknown" /\ stored' = "unknown" /\ live' = TRUE
                  /\ wire' = {} /\ UNCHANGED cleared
               \/ /\ outcome' = "rejected" /\ stored' = "none" /\ live' = FALSE
                  /\ wire' = {} /\ UNCHANGED cleared
               \/ /\ live' = TRUE /\ wire' = wire \ {r} /\ UNCHANGED <<outcome, stored, cleared>>
               \/ /\ outcome' = IF retried /\ Bug # "lateRefusal" THEN "unknown" ELSE "rejected"
                  /\ stored' = IF outcome' = "unknown" THEN "unknown" ELSE "none"
                  /\ live' = (live \/ (wire \ {r}) # {}) /\ wire' = {} /\ UNCHANGED cleared
            /\ UNCHANGED <<revision, submitted, ids, overlap, retried>>

Abandon == /\ outcome = "unknown"
           /\ outcome' = "none" /\ stored' = "none" /\ live' = FALSE
           /\ UNCHANGED <<revision, cleared, submitted, ids, overlap, wire, retried>>

\* A restarted client has no awaiting task from the old client. Pending disk
\* state always goes through Send before another POST, including old files.
Relaunch == /\ outcome' = stored /\ live' = (live \/ wire # {}) /\ wire' = {}
            /\ UNCHANGED <<revision, cleared, submitted, ids, overlap, stored, retried>>

Next == Edit \/ Send \/ Save \/ (\E r \in wire : Reply(r)) \/ Abandon \/ Relaunch
Spec == Init /\ [][Next]_vars
Safe == /\ (cleared => revision = submitted)
        /\ ~overlap
====
