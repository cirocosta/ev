---- MODULE SessionStop ----
EXTENDS Naturals
CONSTANT Bug
VARIABLES current, nextTurn, observed, shown, intent, phase, wire, stopped
vars == <<current, nextTurn, observed, shown, intent, phase, wire, stopped>>

\* Zero means idle; each new turn has a fresh ID within this journal.
Init == /\ current = 1 /\ nextTurn = 2 /\ observed = 1 /\ shown = 1
        /\ intent = 0 /\ phase = "ready" /\ wire = 0 /\ stopped = 0

End == /\ current # 0 /\ current' = 0
       /\ UNCHANGED <<nextTurn, observed, shown, intent, phase, wire, stopped>>

Start == /\ current = 0 /\ nextTurn = 2 /\ current' = nextTurn
         /\ nextTurn' = 3
         /\ UNCHANGED <<observed, shown, intent, phase, wire, stopped>>

\* Stream delivery and SwiftUI rendering need not happen before a tap.
Observe == /\ observed' = current
           /\ UNCHANGED <<current, nextTurn, shown, intent, phase, wire, stopped>>

Render == /\ shown' = observed
          /\ UNCHANGED <<current, nextTurn, observed, intent, phase, wire, stopped>>

Tap == /\ phase = "ready" /\ shown # 0 /\ intent' = shown /\ phase' = "tapped"
       /\ UNCHANGED <<current, nextTurn, observed, shown, wire, stopped>>

Dispatch == /\ phase = "tapped" /\ phase' = "sent"
            /\ wire' = IF Bug = "reread" THEN observed ELSE intent
            /\ UNCHANGED <<current, nextTurn, observed, shown, intent, stopped>>

\* A successful control claim permits admission but cannot change the
\* request's captured turn. The existing wire API accepts an omitted turn.
Admit == /\ phase = "sent" /\ phase' = "done"
         /\ stopped' = IF wire = 0 \/ current = wire \/ Bug = "unchecked"
                       THEN current ELSE 0
         /\ UNCHANGED <<current, nextTurn, observed, shown, intent, wire>>

Next == End \/ Start \/ Observe \/ Render \/ Tap \/ Dispatch \/ Admit
Spec == Init /\ [][Next]_vars
StopsOnlyDisplayedTurn == stopped = 0 \/ stopped = intent
NeverStops == stopped = 0
====
