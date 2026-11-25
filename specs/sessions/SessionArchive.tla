---- MODULE SessionArchive ----
\* One ordinary archive, one server/id, two successive journal incarnations.
\* Zero denotes no row or no active turn. A durable close and its receipt
\* are independent; concurrent clients may delete and recreate the id.
EXTENDS Naturals, Sequences
CONSTANTS Bug, MaxReads
VARIABLES life, turnStep, closed, phase, client, selected, intent, consent, loaded, effect, proof,
          reads, accepted, row, erased
vars == <<life, turnStep, closed, phase, client, selected, intent, consent, loaded, effect, proof,
          reads, accepted, row, erased>>

Empty == <<0, 0>>
Turn == <<0, 1, 0, 2>>[turnStep]
Current == <<life, Turn>>
Init == /\ life = 1 /\ turnStep = 1 /\ closed = FALSE
        /\ phase = "ready" /\ client = "waiting" /\ selected = Empty /\ intent = Empty /\ consent = Empty /\ loaded = 0
        /\ effect = Empty /\ proof = 0
        /\ reads = <<>> /\ accepted = 0 /\ row = Current /\ erased = FALSE

\* An active turn can end and another start between any two steps. In
\* particular, a server preflight and the close under the owner lock differ.
AdvanceTurn == /\ ~closed /\ effect[1] # life /\ turnStep < 4
               /\ turnStep' = turnStep + 1
               /\ UNCHANGED <<life, closed, phase, client, selected, intent, consent, loaded, effect,
                              proof, reads, accepted, row, erased>>
CloseElsewhere == /\ ~closed /\ phase # "stopping" /\ closed' = TRUE
                  /\ UNCHANGED <<life, turnStep, phase, client, selected, intent, consent, loaded,
                                 effect, proof, reads, accepted, row, erased>>
Replace == /\ closed /\ life = 1 /\ life' = 2
           /\ turnStep' = 1 /\ closed' = FALSE
           /\ UNCHANGED <<phase, client, selected, intent, consent, loaded, effect, proof,
                          reads, accepted, row, erased>>

\* The row may already be stale when tapped. Its identity and the server's
\* preflight observation can be separated by a deletion or a replacement.
Tap == /\ phase = "ready" /\ row # Empty /\ selected' = row /\ intent' = row
       /\ phase' = IF row[2] = 0 THEN "preflight" ELSE "offered"
       /\ UNCHANGED <<life, turnStep, closed, client, consent, loaded, effect, proof,
                      reads, accepted, row, erased>>
Observe == /\ phase = "preflight" /\ ~closed
           /\ (life = selected[1] \/ Bug = "lateSelect" \/ (Bug = "select" /\ Turn = 0))
           /\ intent' = Current /\ phase' = IF Turn = 0 THEN "readyToSend" ELSE "offered"
           /\ UNCHANGED <<life, turnStep, closed, client, selected, consent, loaded, effect, proof,
                          reads, accepted, row, erased>>
\* The confirmation belongs to the exact life and turn on the prompt.
Confirm == /\ phase = "offered" /\ phase' = "readyToSend" /\ consent' = intent
           /\ UNCHANGED <<life, turnStep, closed, client, selected, intent, loaded, effect, proof,
                          reads, accepted, row, erased>>
Dismiss == /\ phase = "offered" /\ phase' = "dismissed"
           /\ UNCHANGED <<life, turnStep, closed, client, selected, intent, consent, loaded, effect,
                          proof, reads, accepted, row, erased>>
Send == /\ (phase = "readyToSend" \/ (Bug = "skipConsent" /\ phase = "offered" /\ selected[2] = 0))
        /\ (Bug # "lateSelect" \/ intent[1] = selected[1])
        /\ phase' = "sent"
        /\ intent' = IF Bug = "retarget" /\ selected[2] # 0 THEN <<intent[1], Turn>> ELSE intent
        /\ UNCHANGED <<life, turnStep, closed, client, selected, consent, loaded, effect,
                       proof, reads, accepted, row, erased>>
Load == /\ phase = "sent" /\ ~closed /\ phase' = "loaded" /\ loaded' = life
        /\ UNCHANGED <<life, turnStep, closed, client, selected, intent, consent, effect, proof,
                       reads, accepted, row, erased>>
\* The server resolves the route, then checks turn and incarnation under the
\* close fence. Cancellation is an effect even if the close append fails.
Admit == /\ phase = "loaded" /\ ~closed /\ life = loaded
         /\ (Bug = "turn" \/ Turn = intent[2])
         /\ (Bug = "life" \/ life = intent[1])
         /\ effect' = Current /\ phase' = "stopping"
         /\ UNCHANGED <<life, turnStep, closed, client, selected, intent, consent, loaded, proof,
                        reads, accepted, row, erased>>
FinishClose == /\ phase = "stopping" /\ closed' = TRUE /\ phase' = "receipt"
               /\ UNCHANGED <<life, turnStep, client, selected, intent, consent, loaded, effect,
                              proof, reads, accepted, row, erased>>

\* A timeout leaves the HTTP request alive. A readback can race a later close.
Timeout == /\ phase \in {"sent", "loaded", "stopping", "receipt"}
           /\ client = "waiting" /\ client' = "checking"
           /\ UNCHANGED <<life, turnStep, closed, phase, selected, intent, consent, loaded,
                          effect, proof, reads, accepted, row, erased>>
\* A definite request/append/cleanup error can also trigger a fresh GET.
Error == /\ phase \in {"sent", "stopping", "receipt"}
         /\ client \in {"waiting", "checking"}
         /\ phase' = "failed" /\ client' = "checking"
         /\ UNCHANGED <<life, turnStep, closed, selected, intent, consent, loaded, effect,
                        proof, reads, accepted, row, erased>>
Readback == /\ client = "checking"
            /\ IF closed /\ (Bug = "readback" \/ life = intent[1])
               THEN /\ client' = "confirmed" /\ proof' = life
               ELSE /\ client' = "unconfirmed" /\ UNCHANGED proof
            /\ UNCHANGED <<life, turnStep, closed, phase, selected, intent, consent, loaded,
                           effect, reads, accepted, row, erased>>
Receipt == /\ phase = "receipt" /\ client = "waiting"
           /\ client' = "confirmed" /\ proof' = effect[1]
           /\ UNCHANGED <<life, turnStep, closed, phase, selected, intent, consent, loaded,
                          effect, reads, accepted, row, erased>>
\* Success applies on the main actor. Keep a replacement already visible.
Notice == /\ client = "confirmed" /\ client' = "done"
          /\ accepted' = IF Bug = "fence" THEN accepted ELSE Len(reads)
          /\ row' = IF Bug = "remove" \/ row[1] = intent[1] THEN Empty ELSE row
          /\ erased' = (row[1] > intent[1] /\ row' = Empty)
          /\ UNCHANGED <<life, turnStep, closed, phase, selected, intent, consent, loaded,
                         effect, proof, reads>>

\* Each read gets its generation when scheduled. Sampling and delivery can
\* run in either order relative to other reads, server effects and receipts.
Waiting == <<3, 0>>
Delivered == <<4, 0>>
StartRead == /\ Len(reads) < MaxReads /\ reads' = Append(reads, Waiting)
             /\ UNCHANGED <<life, turnStep, closed, phase, client, selected, intent, consent, loaded,
                            effect, proof, accepted, row, erased>>
Sample(i) == /\ reads[i] = Waiting
             /\ reads' = [reads EXCEPT ![i] = IF closed THEN Empty ELSE Current]
             /\ UNCHANGED <<life, turnStep, closed, phase, client, selected, intent, consent, loaded,
                            effect, proof, accepted, row, erased>>
Publish(i) == /\ reads[i][1] \in 0..2 /\ reads' = [reads EXCEPT ![i] = Delivered]
              /\ row' = IF i > accepted THEN reads[i] ELSE row
              /\ accepted' = IF i > accepted THEN i ELSE accepted
              /\ UNCHANGED <<life, turnStep, closed, phase, client, selected, intent, consent, loaded,
                             effect, proof, erased>>

Next == \/ AdvanceTurn \/ CloseElsewhere \/ Replace
        \/ Tap \/ Observe \/ Confirm \/ Dismiss \/ Send \/ Load \/ Admit \/ FinishClose
        \/ Timeout \/ Error \/ Readback \/ Receipt \/ Notice
        \/ StartRead \/ \E i \in 1..Len(reads) : Sample(i) \/ Publish(i)
Spec == Init /\ [][Next]_vars

OnlyObservedTurn == effect = Empty \/ effect[2] = intent[2]
OnlyVisibleTurn == (selected[2] # 0 /\ effect # Empty) => effect[2] = selected[2]
OnlyObservedLife == effect = Empty \/ effect[1] = intent[1]
OnlySelectedLife == effect = Empty \/ effect[1] = selected[1]
EvidenceForSameLife == proof = 0 \/ proof = intent[1]
ArchivedRowStaysGone == client # "done" \/ row[1] # intent[1]
KeepVisibleReplacement == ~erased
OnlyConfirmedTurn == effect[2] = 0 \/ effect = consent
OnlySelectedPrompt == phase # "offered" \/
                      (intent[1] = selected[1] /\ (selected[2] = 0 \/ intent[2] = selected[2]))
NeverStopsTurnFoundAtPreflight == ~(selected[2] = 0 /\ effect[2] # 0 /\ effect = consent)
====
