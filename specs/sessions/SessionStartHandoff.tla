---- MODULE SessionStartHandoff ----
EXTENDS Naturals, Sequences

\* One identified text session and its first message. A second instance
\* may follow the same Started destination before the first send settles.
CONSTANT Bug
VARIABLES owner, followed, key, wire, journal, unknown
vars == <<owner, followed, key, wire, journal, unknown>>
Init == /\ owner = 1 /\ followed = FALSE /\ key = 1
        /\ wire = {} /\ journal = <<>> /\ unknown = FALSE

\* SwiftUI may construct and discard models. Only a followed model sends.
Follow == /\ ~followed /\ followed' = TRUE /\ wire' = wire \cup {key}
          /\ UNCHANGED <<owner, key, journal, unknown>>

\* Delivery and the observation of a lost receipt are independent.
Admit == \E packet \in wire:
           /\ LET seen == \E n \in 1..Len(journal): journal[n] = packet
              IN IF seen /\ Bug # "doubleAppend" THEN UNCHANGED journal
                 ELSE /\ Len(journal) < 2 /\ journal' = Append(journal, packet)
           /\ wire' = wire \ {packet}
           /\ UNCHANGED <<owner, followed, key, unknown>>
LoseReceipt == /\ followed /\ unknown' = TRUE
               /\ UNCHANGED <<owner, followed, key, wire, journal>>
Retry == /\ unknown /\ wire' = wire \cup {key} /\ unknown' = FALSE
         /\ UNCHANGED <<owner, followed, key, journal>>

\* The route survives. A fresh model has not followed; its delivery may
\* overlap a detached deliver task or the server's earlier journal entry.
Rebuild == /\ owner = 1 /\ owner' = 2 /\ followed' = FALSE /\ unknown' = FALSE
           /\ key' = IF Bug = "perModel" THEN 2 ELSE key
           /\ UNCHANGED <<wire, journal>>

Next == Follow \/ Admit \/ LoseReceipt \/ Retry \/ Rebuild
Spec == Init /\ [][Next]_vars
OneFirstInput == Len(journal) <= 1
====
