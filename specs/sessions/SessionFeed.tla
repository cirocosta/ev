---- MODULE SessionFeed ----
EXTENDS Naturals, Sequences

\* One session at one endpoint. Values represent durable payloads; the index
\* is the wire seq. The phone must show the attached journal, including the
\* identity of records *before* the cursor, when replay reaches its Live.
CONSTANTS MaxRecords, Policy
VARIABLES journal, restored, phase, fold, cursor, held, cut, cache
vars == <<journal, restored, phase, fold, cursor, held, cut, cache>>

Prefix(s, n) == SubSeq(s, 1, n)
Original == [i \in 1..MaxRecords |-> <<"old", i>>]

\* A retained view has its own cursor. The disk cache can be behind or
\* ahead and can be replaced by a different follower before this one opens.
Init ==
    /\ journal = Original /\ restored = FALSE
    /\ \E memory, disk \in 0..MaxRecords :
          /\ fold = Prefix(Original, memory) /\ cache = Prefix(Original, disk)
    /\ phase = "reopen" /\ cut = <<>> /\ cursor = 0 /\ held = 0

RefreshCache ==
    /\ phase = "reopen" /\ restored
    /\ \E n \in 0..Len(journal) : cache' = Prefix(journal, n)
    /\ UNCHANGED <<journal, restored, phase, fold, cursor, held, cut>>

FoldKept ==
    /\ phase = "reopen"
    /\ fold' = fold \o SubSeq(cache, Len(fold)+1, Len(cache))
    /\ cursor' = Len(cache) /\ held' = Len(fold')
    /\ phase' = "offline"
    /\ UNCHANGED <<journal, restored, cut, cache>>

\* A restore at the same address and session id can shorten the journal.
\* Subsequent appends can reuse a seq with a different durable payload.
Restore ==
    /\ phase \in {"offline", "reopen", "reattach"} /\ ~restored
    /\ \E n \in 0..(Len(journal)-1) : journal' = Prefix(journal, n)
    /\ restored' = TRUE
    /\ UNCHANGED <<phase, fold, cursor, held, cut, cache>>

AppendRecord ==
    /\ Len(journal) < MaxRecords
    /\ \E payload \in {"new", "old"} :
          journal' = Append(journal, <<payload, Len(journal)+1>>)
    /\ UNCHANGED <<restored, phase, fold, cursor, held, cut, cache>>

\* Candidate extension: the phone presents a content-bound prefix
\* checkpoint for the retained fold. If the server has that many records,
\* it must attest the same prefix at the cut used for this reply. Equality
\* below models exact checkpoint comparison, including all preceding bytes
\* that affect the fold. A shorter reply is handled by the existing guards.
CheckpointMatches ==
    \/ Policy = "lengthOnly"
    \/ Len(journal) < Len(fold)
    \/ CASE Policy = "lastRecord" -> Len(fold) = 0 \/ journal[Len(fold)] = fold[Len(fold)]
          [] Policy = "diskOnly" /\ Len(cache) = Len(fold) -> Prefix(journal, Len(fold)) = cache
          [] OTHER -> Prefix(journal, Len(fold)) = fold

\* Unload or a departed subscription can end the server's attachment
\* without ending the HTTP connection. The server can either validate the
\* new cut itself or force a checked HTTP reconnect when continuity is lost.
Reattach ==
    /\ phase = "live"
    /\ phase' = "reattach"
    /\ UNCHANGED <<journal, restored, fold, cursor, held, cut, cache>>

Attach ==
    /\ phase \in {"offline", "reattach"}
    /\ LET checks == phase = "offline" \/ Policy # "httpOnly"
           refused == cursor > Len(journal) \/ (checks /\ ~CheckpointMatches)
       IN phase' = IF refused
                   THEN IF phase = "reattach" THEN "offline" ELSE "reset"
                   ELSE "replay"
    /\ cut' = journal
    /\ UNCHANGED <<journal, restored, fold, cursor, held, cache>>

\* On this HTTP connection durable records are ordered. Records between
\* the disk cursor and an ahead-of-disk fold arrive again and are ignored.
ReceiveRecord ==
    /\ phase = "replay" /\ cursor < Len(cut)
    /\ cursor' = cursor + 1
    /\ fold' = IF cursor' > Len(fold)
                THEN Append(fold, cut[cursor']) ELSE fold
    /\ UNCHANGED <<journal, restored, phase, held, cut, cache>>

Live ==
    /\ phase = "replay" /\ cursor = Len(cut)
    /\ phase' = IF cursor < held /\ Policy # "skipHeld"
                 THEN "reset" ELSE "live"
    /\ UNCHANGED <<journal, restored, fold, cursor, held, cut, cache>>

Reset ==
    /\ phase = "reset"
    /\ phase' = "offline" /\ fold' = <<>> /\ cursor' = 0 /\ held' = 0
    /\ cache' = <<>> /\ UNCHANGED <<journal, restored, cut>>

\* Reconnect even if the last replay broke between records and its marker.
Disconnect ==
    /\ phase \in {"replay", "live"}
    /\ phase' = "offline"
    /\ UNCHANGED <<journal, restored, fold, cursor, held, cut, cache>>

Next == RefreshCache \/ FoldKept \/ Restore \/ AppendRecord \/ Attach \/ ReceiveRecord
        \/ Live \/ Reset \/ Disconnect \/ Reattach
Spec == Init /\ [][Next]_vars

\* Compare the actual payload sequence on each side independently; a server
\* append after attach does not retroactively change that reply's watermark.
LiveShowsJournal == phase = "live" => fold = cut
====
