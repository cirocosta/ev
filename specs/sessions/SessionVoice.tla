---- MODULE SessionVoice ----
EXTENDS Naturals, FiniteSets
CONSTANTS Visits, Bug
Rooms == 1..Visits
VARIABLES visit, selected, pc, open, running, stopping, audio, overtook, orphanConflict
vars == <<visit, selected, pc, open, running, stopping, audio, overtook, orphanConflict>>

Init == /\ visit = 0 /\ selected = 0
        /\ pc = [r \in Rooms |-> "unused"] /\ open = [r \in Rooms |-> "none"]
        /\ running = {} /\ stopping = {} /\ audio = {} /\ overtook = FALSE /\ orphanConflict = FALSE

\* The page publishes .connecting before its Start Task waits on the last release.
Start == /\ selected = 0 /\ visit < Visits /\ visit' = visit + 1
         /\ selected' = visit' /\ pc' = [pc EXCEPT ![visit'] = "waiting"]
         /\ UNCHANGED <<open, running, stopping, audio, overtook, orphanConflict>>

PriorDone(r) == IF r = 1 THEN TRUE ELSE pc[r-1] \in {"done", "unknown"}
\* 'waiting' includes the permission prompt. Both gates precede the POST.
Ask(r) == /\ selected = r /\ pc[r] = "waiting" /\ PriorDone(r)
          /\ open' = [open EXCEPT ![r] = "sent"] /\ pc' = [pc EXCEPT ![r] = "opening"]
          /\ overtook' = (overtook \/ \E old \in 1..(r-1): pc[old] \in {"opening", "closing", "retry"})
          /\ UNCHANGED <<visit, selected, running, stopping, audio, orphanConflict>>

\* End is synchronous locally. The pending open can still reach the server.
End(r) == /\ selected = r /\ selected' = 0 /\ audio' = audio \ {r}
          /\ pc' = [pc EXCEPT ![r] = CASE @ = "waiting" -> "skipped"
                                    [] @ = "joined" -> "closing"
                                    [] OTHER -> @]
          /\ UNCHANGED <<visit, open, running, stopping, overtook, orphanConflict>>

\* Server admission reads and updates the session lease under the same mutex.
\* A stop request alone does not release the lease while the old owner closes.
Admit(r) ==
    /\ open[r] = "sent"
    /\ LET busy == IF Bug = "stopIsRelease" THEN running \ stopping ELSE running IN
       IF busy # {}
       THEN /\ open' = [open EXCEPT ![r] = "busy"] /\ UNCHANGED running
            /\ orphanConflict' = (orphanConflict \/ \E old \in busy :
                                        old < r /\ pc[old] = "unknown")
       ELSE /\ open' = [open EXCEPT ![r] = "ok"] /\ running' = running \cup {r}
            /\ UNCHANGED orphanConflict
    /\ UNCHANGED <<visit, selected, pc, stopping, audio, overtook>>

\* A transport failure can precede or follow remote admission. The client
\* has no room key. The POST and the server room survive a local timeout.
OpenFailed(r) ==
    /\ pc[r] = "opening"
    /\ pc' = [pc EXCEPT ![r] = IF open[r] = "busy" THEN "done" ELSE "unknown"]
    /\ selected' = IF selected = r THEN 0 ELSE selected
    /\ UNCHANGED <<visit, open, running, stopping, audio, overtook, orphanConflict>>

Received(r) ==
    /\ pc[r] = "opening" /\ open[r] = "ok"
    /\ IF selected = r \/ Bug = "lateAttach"
       THEN /\ pc' = [pc EXCEPT ![r] = "joined"] /\ audio' = audio \cup {r}
       ELSE /\ pc' = [pc EXCEPT ![r] = "closing"] /\ UNCHANGED audio
    /\ UNCHANGED <<visit, selected, open, running, stopping, overtook, orphanConflict>>

\* A keyed DELETE, a socket close or the join deadline requests stop.
\* A release of that particular server room follows completed owner cleanup.
Stop(r) == /\ r \in running \ stopping /\ stopping' = stopping \cup {r}
           /\ UNCHANGED <<visit, selected, pc, open, running, audio, overtook, orphanConflict>>
Release(r) == /\ r \in stopping
              /\ running' = running \ {r} /\ stopping' = stopping \ {r}
              /\ UNCHANGED <<visit, selected, pc, open, audio, overtook, orphanConflict>>

\* A confirmed DELETE observes release. Two failed DELETEs settle this
\* phone's ordinary End/Start chain even if the server still owns the room.
EndReply(r) == /\ pc[r] \in {"closing", "retry"}
               /\ \/ /\ r \notin running /\ pc' = [pc EXCEPT ![r] = "done"]
                  \/ /\ pc' = [pc EXCEPT ![r] = IF @ = "closing" THEN "retry" ELSE "done"]
               /\ UNCHANGED <<visit, selected, open, running, stopping, audio, overtook, orphanConflict>>

\* Ending B while it waits must still pass A's release dependency to C.
Skip(r) == /\ pc[r] = "skipped" /\ (PriorDone(r) \/ Bug = "forgetPrior")
           /\ pc' = [pc EXCEPT ![r] = "done"]
           /\ UNCHANGED <<visit, selected, open, running, stopping, audio, overtook, orphanConflict>>

Next == Start \/ \E r \in Rooms :
           Ask(r) \/ End(r) \/ Admit(r) \/ OpenFailed(r) \/ Received(r)
           \/ Stop(r) \/ Release(r) \/ EndReply(r) \/ Skip(r)

Spec == Init /\ [][Next]_vars
ReleaseOrder == ~overtook
OnlySelectedAudio == audio \subseteq {selected}
OneRoom == Cardinality(running) <= 1

\* Desired in #1495. This separately checked property fails with Bug = "none".
\* A replacement is bounced by an older local visit whose admission was unknown.
NoOrphanConflict == ~orphanConflict
====
