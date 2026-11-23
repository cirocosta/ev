---- MODULE GitHubWrite ----
\* One GitHub write operation as crates/ev-session/src/github/writes.rs runs
\* it. Handlers are requests that carry the operation id (a POST retry, a GET,
\* or startup recovery). Each takes the operation's lock, loads the record,
\* reads the settings, and moves the durable phase on. GitHub may apply a
\* request whose reply is lost, and may apply a request that was on the wire
\* when the server crashed. The marker search finds an applied write only
\* once GitHub lists it (the index lags).
\*
\* Promise: GitHub holds at most one copy of the write; a write reported
\* applied exists; a write reported rejected does not; a write recorded under
\* one credential is never sent under another.
\*
\* Bug selects a broken policy, to show each guard matters:
\*   "none"     the implemented protocol
\*   "requeue"  an unknown write whose marker is not found is queued again
\*   "nolock"   handlers do not exclude each other
\*   "recover"  a claim found after a crash is treated as queued
\*   "cred"     a queued write is sent without comparing credentials
\*   "reread"   the request reads the token again after the comparison
EXTENDS Naturals, FiniteSets
CONSTANTS Handlers, Bug, MaxCrashes
VARIABLES phase, pc, seen, token, effects, listed, cred, opcred, sentcred, crashes
vars == <<phase, pc, seen, token, effects, listed, cred, opcred, sentcred, crashes>>

Phases == {"none", "queued", "claimed", "applied", "rejected", "unknown"}

Init == /\ phase = "none"
        /\ pc = [h \in Handlers |-> "idle"]
        /\ seen = [h \in Handlers |-> "none"]
        /\ token = [h \in Handlers |-> 0]
        /\ effects = 0 /\ listed = FALSE
        /\ cred = 1 /\ opcred = 0 /\ sentcred = {}
        /\ crashes = 0

Free == \A g \in Handlers : pc[g] = "idle"

\* a request with the operation id takes the lock, loads the record and
\* reads the settings: the token it compares is the token it sends with.
Acquire(h) == /\ pc[h] = "idle" /\ (Bug = "nolock" \/ Free)
              /\ pc' = [pc EXCEPT ![h] = "held"]
              /\ seen' = [seen EXCEPT ![h] = phase]
              /\ token' = [token EXCEPT ![h] = cred]
              /\ UNCHANGED <<phase, effects, listed, cred, opcred, sentcred, crashes>>

\* the first request records the intent and the submitting credential.
Record(h) == /\ pc[h] = "held" /\ seen[h] = "none"
             /\ phase' = "queued" /\ opcred' = token[h]
             /\ seen' = [seen EXCEPT ![h] = "queued"]
             /\ UNCHANGED <<pc, token, effects, listed, cred, sentcred, crashes>>

\* a new credential never sends a queued write; nothing was sent.
RejectCredential(h) == /\ pc[h] = "held" /\ seen[h] = "queued"
                       /\ token[h] # opcred /\ Bug # "cred"
                       /\ phase' = "rejected" /\ pc' = [pc EXCEPT ![h] = "idle"]
                       /\ UNCHANGED <<seen, token, effects, listed, cred, opcred, sentcred, crashes>>

\* the claim is durable before anything leaves. It acts on the record as the
\* handler loaded it: the lock is what keeps that copy current.
Claim(h) == /\ pc[h] = "held" /\ seen[h] = "queued"
            /\ (token[h] = opcred \/ Bug = "cred")
            /\ phase' = "claimed" /\ pc' = [pc EXCEPT ![h] = "claimed"]
            /\ seen' = [seen EXCEPT ![h] = "claimed"]
            /\ UNCHANGED <<token, effects, listed, cred, opcred, sentcred, crashes>>

\* the one request to GitHub, never repeated by the dispatcher.
Send(h) == /\ pc[h] = "claimed"
           /\ pc' = [pc EXCEPT ![h] = "sent"]
           /\ sentcred' = sentcred \cup {IF Bug = "reread" THEN cred ELSE token[h]}
           /\ UNCHANGED <<phase, seen, token, effects, listed, cred, opcred, crashes>>

\* GitHub answers: applied, refused, or the reply is lost after or before
\* GitHub applied it. Effects are bounded only to keep the model finite.
Reply(h) == /\ pc[h] = "sent" /\ effects < 3
            /\ \/ /\ phase' = "applied" /\ effects' = effects + 1
               \/ /\ phase' = "rejected" /\ effects' = effects
               \/ /\ phase' = "unknown" /\ effects' \in {effects, effects + 1}
            /\ pc' = [pc EXCEPT ![h] = "held"]
            /\ seen' = [seen EXCEPT ![h] = phase']
            /\ UNCHANGED <<token, listed, cred, opcred, sentcred, crashes>>

\* a claim loaded by a holder of the lock: its dispatcher died.
Recover(h) == /\ pc[h] = "held" /\ seen[h] = "claimed"
              /\ LET next == IF Bug = "recover" THEN "queued" ELSE "unknown" IN
                 /\ phase' = next /\ seen' = [seen EXCEPT ![h] = next]
              /\ UNCHANGED <<pc, token, effects, listed, cred, opcred, sentcred, crashes>>

\* look for the marker by the same account; only positive evidence counts.
Reconcile(h) == /\ pc[h] = "held" /\ seen[h] = "unknown"
                /\ phase' = IF effects >= 1 /\ listed THEN "applied"
                            ELSE IF Bug = "requeue" THEN "queued" ELSE "unknown"
                /\ pc' = [pc EXCEPT ![h] = "idle"]
                /\ UNCHANGED <<seen, token, effects, listed, cred, opcred, sentcred, crashes>>

Release(h) == /\ pc[h] = "held" /\ seen[h] \in {"applied", "rejected"}
              /\ pc' = [pc EXCEPT ![h] = "idle"]
              /\ UNCHANGED <<phase, seen, token, effects, listed, cred, opcred, sentcred, crashes>>

\* GitHub's list starts to show what it applied.
Index == /\ effects >= 1 /\ ~listed /\ listed' = TRUE
         /\ UNCHANGED <<phase, pc, seen, token, effects, cred, opcred, sentcred, crashes>>

\* the operator replaces the token, once.
Rotate == /\ cred = 1 /\ cred' = 2
          /\ UNCHANGED <<phase, pc, seen, token, effects, listed, opcred, sentcred, crashes>>

\* the server dies: every handler is gone, the disk stays, and a request on
\* the wire may still be applied.
Crash == LET onWire == Cardinality({h \in Handlers : pc[h] = "sent"}) IN
         /\ crashes < MaxCrashes /\ effects + onWire <= 3
         /\ crashes' = crashes + 1
         /\ pc' = [h \in Handlers |-> "idle"]
         /\ effects' \in effects .. (effects + onWire)
         /\ UNCHANGED <<phase, seen, token, listed, cred, opcred, sentcred>>

Next == \/ \E h \in Handlers : \/ Acquire(h) \/ Record(h) \/ RejectCredential(h)
                               \/ Claim(h) \/ Send(h) \/ Reply(h) \/ Recover(h)
                               \/ Reconcile(h) \/ Release(h)
        \/ Index \/ Rotate \/ Crash

Spec == Init /\ [][Next]_vars

TypeOK == /\ phase \in Phases
          /\ pc \in [Handlers -> {"idle", "held", "claimed", "sent"}]
          /\ effects \in 0..3

Safe == /\ effects <= 1
        /\ (phase = "applied" => effects = 1)
        /\ (phase = "rejected" => effects = 0)
        /\ sentcred \subseteq {opcred}

\* progress needs requests to keep arriving (a client looking again, or
\* recovery), GitHub to answer each request, and the index to catch up.
Fairness == /\ \A h \in Handlers :
                 /\ WF_vars(Acquire(h)) /\ WF_vars(Record(h))
                 /\ WF_vars(RejectCredential(h)) /\ WF_vars(Claim(h))
                 /\ WF_vars(Send(h)) /\ WF_vars(Reply(h)) /\ WF_vars(Recover(h))
                 /\ WF_vars(Reconcile(h)) /\ WF_vars(Release(h))
            /\ WF_vars(Index)
FairSpec == Spec /\ Fairness

\* a recorded write ends applied, rejected or unknown...
Settles == (phase = "queued") ~> (phase \in {"applied", "rejected", "unknown"})
\* ...and an unknown one that GitHub did apply is found.
Found == (phase = "unknown" /\ effects = 1) ~> (phase = "applied")
====
