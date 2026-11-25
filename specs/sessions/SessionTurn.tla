---- MODULE SessionTurn ----
EXTENDS Naturals, Sequences

CONSTANT Bug
VARIABLES turn, target, phase, attempt, uncertain, wire, journal
vars == <<turn, target, phase, attempt, uncertain, wire, journal>>

(* The displayed composer offers Steer for A. Before its action runs, the
   session can finish A or start B. Slots 1 and 2 send the original and
   its retry. Slot 3 is the person sending again after taking back an
   explicitly refused input, a turn mismatch included: the phone sends
   nothing by itself, as a mismatch speaks only for the journal that
   answered. Slot 3 is automatic only in the broken "conflict" variant. *)
Slots == 1..3
InputId(i) == IF i = 3 \/ (i = 2 /\ Bug = "fresh") THEN i ELSE 1
Running == CASE turn \in {"modelA", "shellA"} -> "A"
             [] turn = "modelB" -> "B"
             [] OTHER -> "none"

Init == /\ turn \in {"modelA", "shellA"} /\ target = "unset"
        /\ phase = "ready" /\ attempt = 0 /\ uncertain = FALSE
        /\ wire = [i \in Slots |-> "absent"] /\ journal = <<>>

Post(i) == /\ \/ /\ i = 1 /\ phase = "ready"
               \/ /\ i = 2 /\ phase \in {"unknown", "refused"} /\ attempt = 1
               \/ /\ i = 3 /\ phase \in {"replace", "editing"}
           /\ phase' = "waiting" /\ attempt' = i
           /\ target' = IF i = 1 THEN (IF Bug = "reread" THEN Running ELSE "A") ELSE target
           /\ wire' = [wire EXCEPT ![i] = IF phase = "editing" THEN "editInFlight" ELSE "inFlight"]
           /\ UNCHANGED <<turn, uncertain, journal>>

(* The session owner serializes these checks with append and turn end.
   Each append is a separate durable input, including a buggy duplicate
   with the very same ID. The entry's context records who got the input. *)
Admit(i) ==
    /\ wire[i] \in {"inFlight", "editInFlight"}
    /\ LET replay == \E k \in 1..Len(journal) : journal[k].id = InputId(i)
           response == IF replay THEN "ok"
                       ELSE IF i = 3 THEN "ok"
                       ELSE IF turn = "shellA" THEN "conflict"
                       ELSE IF target # "none" /\ target # Running THEN "mismatch"
                       ELSE "ok"
           mode == CASE wire[i] = "editInFlight" -> "edit"
                   [] i = 3 -> "queue" [] OTHER -> "steer"
           after == IF \E j \in 1..2 : wire[j] = "mismatch" THEN "mismatch" ELSE "other"
           entry == [id |-> InputId(i), mode |-> mode, after |-> after,
                     running |-> Running, bound |-> IF i = 3 THEN "none" ELSE target]
       IN /\ wire' = [wire EXCEPT ![i] = response]
          /\ journal' = IF response = "ok" /\ (~replay \/ Bug = "appendReplay")
                        THEN Append(journal, entry) ELSE journal
    /\ UNCHANGED <<turn, target, phase, attempt, uncertain>>

(* Credentials can expire before a retry. A refusal here says nothing
   about an earlier POST, whose response could already have been lost. *)
Deny(i) == /\ wire[i] \in {"inFlight", "editInFlight"}
           /\ wire' = [wire EXCEPT ![i] = "denied"]
           /\ UNCHANGED <<turn, target, phase, attempt, uncertain, journal>>

(* A timed-out POST can still arrive. HTTP completion and seeing the
   corresponding journal record are independent. *)
Timeout == /\ phase = "waiting" /\ phase' = "unknown" /\ uncertain' = TRUE
           /\ UNCHANGED <<turn, target, attempt, wire, journal>>

(* An intermediary can return a coded 4xx while the submitted input is
   already in the journal or still on the wire. A freshly editable draft
   lets the person send again under a different ID. *)
Gateway == /\ phase = "waiting"
           /\ IF Bug = "gateway" THEN /\ phase' = "refused" /\ UNCHANGED uncertain
              ELSE /\ phase' = "unknown" /\ uncertain' = TRUE
           /\ UNCHANGED <<turn, target, attempt, wire, journal>>

TakeBack == /\ phase = "refused" /\ (~uncertain \/ Bug = "forget") /\ attempt < 3
            /\ phase' = "editing"
            /\ UNCHANGED <<turn, target, attempt, uncertain, wire, journal>>

Receive ==
    /\ phase = "waiting"
    /\ wire[attempt] \in {"ok", "mismatch", "conflict", "denied"}
    /\ phase' = CASE wire[attempt] = "ok" -> "done"
                  [] wire[attempt] = "conflict" /\ Bug = "conflict" -> "replace"
                  [] OTHER -> "refused"
    /\ UNCHANGED <<turn, target, attempt, uncertain, wire, journal>>

Observe == /\ phase \in {"waiting", "unknown", "refused"} /\ Len(journal) > 0
           /\ phase' = "done"
           /\ UNCHANGED <<turn, target, attempt, uncertain, wire, journal>>

EndTurn == /\ Running = "A" /\ turn' = "idle"
           /\ UNCHANGED <<target, phase, attempt, uncertain, wire, journal>>
StartNext == /\ turn = "idle" /\ turn' = "modelB"
             /\ UNCHANGED <<target, phase, attempt, uncertain, wire, journal>>

Next == \/ \E i \in Slots : Post(i) \/ Admit(i) \/ Deny(i)
        \/ Timeout \/ Gateway \/ TakeBack \/ Receive \/ Observe \/ EndTurn \/ StartNext
Spec == Init /\ [][Next]_vars

AtMostOneInput == Len(journal) <= 1
QueueOnlyAfterTarget == \A k \in 1..Len(journal) : journal[k].mode = "queue" => journal[k].running # "A"
OnlySteerDisplayedTurn == \A k \in 1..Len(journal) : journal[k].mode = "steer" => (journal[k].bound = "A" /\ journal[k].running = "A")

(* Reachability check: after a definitive turn mismatch the person can
   still take the input back and send it anew. *)
NoReplacement == \A k \in 1..Len(journal) : ~(journal[k].mode = "edit" /\ journal[k].after = "mismatch")

====
