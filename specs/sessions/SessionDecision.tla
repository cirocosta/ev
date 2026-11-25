---- MODULE SessionDecision ----
EXTENDS Naturals, Sequences

\* One iOS response to a local question or approval, with a competing Desk
\* controller. The two possible requests have distinct, never-reused IDs.
\* "none" implements the proposed local decision in #1500. "split" is the
\* commandClaiming path at e7d07a933. The others weaken one server check.
CONSTANT Bug
VARIABLES pending, issued, journal, owner, seen, request, phase, retried, receipt,
          open, storage, phoneFrames
vars == <<pending, issued, journal, owner, seen, request, phase, retried, receipt,
          open, storage, phoneFrames>>

Choices == {"yes", "no"}
Empty == [id |-> 0, value |-> "none"]
Entry(id, requestID, value) ==
    [id |-> id, intended |-> requestID, value |-> value]

Init == /\ pending = 1 /\ issued = 1 /\ journal = <<>> /\ owner = "desk"
        /\ seen = 1 /\ request = Empty /\ phase = "idle" /\ retried = FALSE
        /\ receipt = "none" /\ open = TRUE /\ storage = "ready" /\ phoneFrames = 0

\* The phone observes the current item through its fold or a list snapshot.
\* Its last observation may be arbitrarily old at the tap. Capture the ID
\* here, before transport, and preserve it across every retry.
Observe == /\ seen' = pending
           /\ UNCHANGED <<pending, issued, journal, owner, request, phase,
                          retried, receipt, open, storage, phoneFrames>>
Tap(v) == /\ phase = "idle" /\ seen # 0
          /\ request' = [id |-> seen, value |-> v] /\ phase' = "wire"
          /\ UNCHANGED <<pending, issued, journal, owner, seen, retried,
                         receipt, open, storage, phoneFrames>>

DeskClaim == /\ open /\ owner' = "desk"
             /\ UNCHANGED <<pending, issued, journal, seen, request, phase,
                            retried, receipt, open, storage, phoneFrames>>
DeskAnswer(v) == /\ open /\ storage # "uncertain" /\ pending # 0 /\ owner = "desk"
                 /\ journal' = Append(journal, Entry(pending, pending, v))
                 /\ pending' = 0
                 /\ UNCHANGED <<issued, owner, seen, request, phase,
                                retried, receipt, open, storage, phoneFrames>>
NextItem == /\ open /\ storage # "uncertain" /\ pending = 0 /\ issued = 1 /\ issued' = 2 /\ pending' = 2
            /\ UNCHANGED <<journal, owner, seen, request, phase, retried,
                           receipt, open, storage, phoneFrames>>

\* Closing or stopping may fence new mutations before a pending item vanishes.
BeginClose == /\ open /\ open' = FALSE
              /\ UNCHANGED <<pending, issued, journal, owner, seen, request, phase,
                             retried, receipt, storage, phoneFrames>>
\* A complete line may survive a sync error. While repair is owed, the
\* in-memory question can look pending; the decision fold is rebuilt before
\* another local decision is admitted. Ownership stays with the same actor.
Repair == /\ storage = "uncertain" /\ storage' = "repaired" /\ pending' = 0
          /\ UNCHANGED <<issued, journal, owner, seen, request, phase, retried,
                         receipt, open, phoneFrames>>

\* Current EvKit issues an unconditional claim after not_controller. A
\* competing answer or explicit Take Control can interleave at either await.
NeedControl == /\ Bug = "split" /\ phase = "wire" /\ owner = "desk"
               /\ phase' = "claim"
               /\ UNCHANGED <<pending, issued, journal, owner, seen, request,
                              retried, receipt, open, storage, phoneFrames>>
Claim == /\ open /\ phase = "claim" /\ phase' = "retryWire" /\ owner' = "phone"
         /\ phoneFrames' = phoneFrames + 1
         /\ UNCHANGED <<pending, issued, journal, seen, request, retried, receipt, open, storage>>

Recorded(exact) ==
    \E i \in 1..Len(journal) :
        /\ journal[i].id = request.id
        /\ (~exact \/ journal[i].value = request.value)

\* The real server checks the captured ID under its owner lock. The proposed
\* operation also validates the payload and appends before publishing control.
\* "crash" loses the owner and response after durable append but before the
\* transfer can be observed; "failed" is a definite pre-append failure.
Dispatch(result) ==
    /\ storage # "uncertain" /\ phase \in {"wire", "retryWire"}
    /\ ~(Bug = "split" /\ phase = "wire" /\ owner = "desk")
    /\ phase' = IF result \in {"crash", "uncertain"} THEN "unknown" ELSE "reply"
    /\ LET current == pending # 0 /\ (request.id = pending \/ Bug = "retarget")
           permitted == (open \/ Bug = "unfenced") /\ (Bug # "split" \/ owner # "desk")
           fresh == permitted /\ current /\ request.value \in Choices
           append == fresh /\ result # "failed"
           replay == permitted /\ Recorded(Bug # "anyReceipt")
           transfer == IF append THEN Bug # "split" /\ result = "normal" /\ owner # "phone"
                       ELSE Bug = "reclaim" /\ replay
       IN /\ result = "normal" \/ fresh
          /\ journal' = IF append THEN Append(journal, Entry(pending, request.id, request.value))
                        ELSE IF Bug = "duplicate" /\ replay
                             THEN Append(journal, Entry(request.id, request.id, request.value))
                             ELSE journal
          /\ pending' = IF append /\ result # "uncertain" THEN 0 ELSE pending
          /\ storage' = IF result = "uncertain" THEN "uncertain" ELSE storage
          /\ phoneFrames' = IF transfer THEN phoneFrames + 1 ELSE phoneFrames
          /\ owner' = IF result = "crash" THEN "none"
                      ELSE IF transfer THEN "phone" ELSE owner
          /\ receipt' = IF result \in {"crash", "uncertain"} THEN "none"
                        ELSE IF append \/ replay THEN "ok" ELSE "refused"
    /\ UNCHANGED <<issued, seen, request, retried, open>>

Reply == /\ phase = "reply" /\ phase' \in {"done", "unknown"}
         /\ UNCHANGED <<pending, issued, journal, owner, seen, request,
                        retried, receipt, open, storage, phoneFrames>>
Retry == /\ phase = "unknown" /\ ~retried /\ retried' = TRUE /\ phase' = "wire"
         /\ receipt' = "none"
         /\ UNCHANGED <<pending, issued, journal, owner, seen, request, open, storage, phoneFrames>>

Next == \/ Observe \/ DeskClaim \/ NextItem \/ NeedControl \/ Claim \/ Reply \/ Retry
        \/ BeginClose \/ Repair
        \/ \E v \in Choices : DeskAnswer(v)
        \/ \E v \in Choices \cup {"invalid"} : Tap(v)
        \/ \E result \in {"normal", "failed", "uncertain", "crash"} : Dispatch(result)
Spec == Init /\ [][Next]_vars

OnlyNewDecisionTransfers ==
    [][((owner # "phone" /\ owner' = "phone") \/ phoneFrames' > phoneFrames)
        => Len(journal') > Len(journal)]_vars
ClosedRefusesNewDecisions == [][~open => journal' = journal]_vars
OnlyObservedItem == \A i \in 1..Len(journal) : journal[i].id = journal[i].intended
OncePerItem == \A i,j \in 1..Len(journal) : journal[i].id = journal[j].id => i = j
TruthfulReceipt == receipt = "ok" => Recorded(TRUE)
\* Positive control: an uncertain sync recovered without a restart can be
\* retried successfully while another client retains control throughout.
NoRecoveredRetry ==
    ~(storage = "repaired" /\ retried /\ receipt = "ok" /\
      owner = "desk" /\ phoneFrames = 0)
====
