---- MODULE SessionVoiceAudio ----
EXTENDS Naturals
CONSTANT Split
VARIABLES a, b, count, active, gate
vars == <<a, b, count, active, gate>>

\* A's engine is up. A and B use their own queues but the same OS audio
\* session. A new room can start while A's queued physical teardown runs.
Init == /\ a = "up" /\ b = "off" /\ count = 1 /\ active = TRUE /\ gate = "free"

EndA == /\ a = "up" /\ a' = "queued"
        /\ UNCHANGED <<b, count, active, gate>>

\* A stops its engine, drops the count, and if last, owes the OS a call.
\* The shared room owner holds the gate through that call.
DropA == /\ a = "queued" /\ gate = "free" /\ count' = count - 1
         /\ a' = IF count' = 0 THEN "owesOff" ELSE "down"
         /\ gate' = IF count' = 0 /\ ~Split THEN "A" ELSE "free"
         /\ UNCHANGED <<b, active>>

DeactivateA == /\ a = "owesOff" /\ a' = "down" /\ active' = FALSE
               /\ gate' = "free" /\ UNCHANGED <<b, count>>

ActivateB == /\ a # "up" /\ b = "off" /\ gate = "free"
             /\ active' = TRUE /\ b' = "activated"
             /\ gate' = IF Split THEN "free" ELSE "B"
             /\ UNCHANGED <<a, count>>

CountB == /\ b = "activated" /\ count' = count + 1 /\ b' = "up"
          /\ gate' = "free" /\ UNCHANGED <<a, active>>

Next == EndA \/ DropA \/ DeactivateA \/ ActivateB \/ CountB
Spec == Init /\ [][Next]_vars
ReplacementHasAudioSession == b = "up" => active
====
