---- MODULE SessionStart ----
EXTENDS Naturals, FiniteSets

\* One text Start and retries in a surviving composer. The phone can time
\* out before the server admits the request or after it admits the request.
\* Keep the earlier request deliverable even after a later retry succeeds.
CONSTANT Bug
VARIABLES kind, phase, key, retained, uncertain, wire, sessions, draft, captured,
          cleared, opened, destination
vars == <<kind, phase, key, retained, uncertain, wire, sessions, draft, captured,
          cleared, opened, destination>>

Machines == {"a", "b"}
OtherId(id) == IF id = 1 THEN 2 ELSE 1
\* Two edits return to identical words at a different revision.
Words(r) == IF r = 2 THEN "B" ELSE "A"

Init == /\ kind \in {"folder", "repo"}
        /\ phase = "ready" /\ key = <<"a", 1>> /\ retained = FALSE
        /\ uncertain = FALSE /\ wire = {} /\ sessions = {}
        /\ draft = 1 /\ captured = 0 /\ cleared = FALSE /\ opened = 0 /\ destination = 0

\* The currently tracked request is represented by phase/key. wire is the
\* set of timed-out requests that may still reach a server. Repeated
\* packets with the same key have the same durable effect.
Send == /\ phase = "ready"
        /\ \E m \in Machines:
             LET target == IF retained /\ Bug # "reroute" THEN key[1] ELSE m
                 id == IF retained /\ Bug = "freshId" THEN OtherId(key[2]) ELSE key[2]
             IN key' = <<target, id>>
        /\ captured' = IF retained THEN captured ELSE draft
        /\ retained' = TRUE /\ phase' = "sent"
        /\ UNCHANGED <<kind, uncertain, wire, sessions, draft, cleared, opened, destination>>

Admit == /\ phase = "sent" /\ sessions' = sessions \cup {key}
         /\ phase' = "accepted"
         /\ UNCHANGED <<kind, key, retained, uncertain, wire, draft, captured, cleared, opened, destination>>

Timeout == /\ phase \in {"sent", "accepted"} /\ phase' = "ready"
           /\ uncertain' = TRUE
           /\ wire' = IF phase = "sent" THEN wire \cup {key} ELSE wire
           /\ UNCHANGED <<kind, key, retained, sessions, draft, captured, cleared, opened, destination>>

LateAdmit == \E previous \in wire:
               /\ sessions' = sessions \cup {previous}
               /\ wire' = wire \ {previous}
               /\ UNCHANGED <<kind, phase, key, retained, uncertain, draft, captured, cleared, opened, destination>>

\* This transmission definitely failed before admission. A refusal cannot
\* speak for a transmission whose reply was previously lost.
Refuse == /\ kind = "folder" /\ phase = "sent" /\ phase' = "ready"
          /\ retained' = (uncertain /\ Bug # "forgetOnRefusal")
          /\ key' = IF retained' THEN key ELSE <<key[1], OtherId(key[2])>>
          /\ uncertain' = retained'
          /\ UNCHANGED <<kind, wire, sessions, draft, captured, cleared, opened, destination>>

\* A proxy error can arrive on either side of durable admission. A request
\* forwarded before the timeout can still arrive later.
Gateway == /\ phase \in {"sent", "accepted"} /\ phase' = "ready"
           /\ retained' = (Bug # "gateway" \/ uncertain)
           /\ uncertain' = retained'
           /\ key' = IF retained' THEN key ELSE <<key[1], OtherId(key[2])>>
           /\ wire' = IF phase = "sent" THEN wire \cup {key} ELSE wire
           /\ UNCHANGED <<kind, sessions, draft, captured, cleared, opened, destination>>

\* End of a repository preparation with an EV-coded 4xx. This request is
\* finished. It may already have created a journal before composition failed.
PreparationFailed ==
    /\ kind = "repo" /\ phase \in {"sent", "accepted"}
    /\ phase' = IF uncertain \/ Bug = "preparation" THEN "ready" ELSE "lookup"
    /\ retained' = (Bug # "preparation" \/ uncertain)
    /\ key' = IF retained' THEN key ELSE <<key[1], OtherId(key[2])>>
    /\ UNCHANGED <<kind, uncertain, wire, sessions, draft, captured, cleared, opened, destination>>

Lookup == /\ phase = "lookup" /\ phase' = "ready"
          /\ \/ /\ key \notin sessions \* authoritative 404 not_found
                /\ retained' = FALSE /\ key' = <<key[1], OtherId(key[2])>>
             \/ /\ retained' = TRUE /\ UNCHANGED key \* exists or read failed
          /\ uncertain' = retained'
          /\ UNCHANGED <<kind, wire, sessions, draft, captured, cleared, opened, destination>>

Edit == /\ phase # "opened" /\ draft < 3 /\ draft' = draft+1
        /\ UNCHANGED <<kind, phase, key, retained, uncertain, wire, sessions, captured, cleared, opened, destination>>

\* A visible success or an explicitly chosen delayed Open consumes the
\* captured revision. Edits can occur even after the client receives success.
Receipt == /\ phase = "accepted"
           /\ \E responseId \in 1..2:
                IF responseId = key[2] \/ Bug = "wrongResult"
                THEN /\ phase' = "openable" /\ destination' = responseId
                     /\ UNCHANGED uncertain
                ELSE /\ phase' = "ready" /\ uncertain' = TRUE
                     /\ UNCHANGED destination
           /\ UNCHANGED <<kind, key, retained, wire, sessions, draft, captured, cleared, opened>>
Open == /\ phase = "openable" /\ phase' = "opened"
        /\ opened' = IF Bug = "readLiveDraft" THEN draft ELSE captured
        /\ cleared' = IF Bug = "sameWords" THEN Words(draft) = Words(captured) ELSE draft = captured
        /\ UNCHANGED <<kind, key, retained, uncertain, wire, sessions, draft, captured, destination>>

Next == Send \/ Admit \/ Timeout \/ LateAdmit \/ Refuse \/ Gateway \/ PreparationFailed
        \/ Lookup \/ Edit \/ Receipt \/ Open
Spec == Init /\ [][Next]_vars
SingleSession == Cardinality(sessions) <= 1
RightSession == opened # 0 => destination = key[2]
PreserveEdits == cleared => draft = captured
CapturedPrompt == opened # 0 => Words(opened) = Words(captured)
====
