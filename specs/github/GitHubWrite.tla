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
\* applied exists; a write reported rejected does not, and never will, also
\* when the client was told so; a write recorded under one credential is
\* never sent under another, nor to another API address; a client is shown a retained status (with its
\* receipt, or a conflict's current text) only while the repository is
\* listed and under the credential that submitted the write.
\*
\* Bug selects a broken policy, to show each guard matters:
\*   "none"     the implemented protocol
\*   "requeue"  an unknown write whose marker is not found is queued again
\*   "nolock"   handlers do not exclude each other
\*   "recover"  a claim found after a crash is treated as queued
\*   "cred"     a queued write is sent without comparing credentials
\*   "reread"   the request reads the token again after the comparison
\*   "abort"    a refused pre-send read answers the client with the refusal
\*              and leaves the record queued (found by independent review)
\*   "status"   a client's request returns a retained record without checking
\*              the repository and the credential (found by independent review)
\*   "dest"     the credential compared is the token alone, not the API address
\*              it is sent to (found by independent review)
EXTENDS Naturals, FiniteSets
CONSTANTS Handlers, Bug, MaxCrashes
VARIABLES phase, pc, seen, token, effects, listed, cred, opcred, sentcred, crashes, told,
          allowed, auth, client, leaked, api, opapi, where
vars == <<phase, pc, seen, token, effects, listed, cred, opcred, sentcred, crashes, told,
          allowed, auth, client, leaked, api, opapi, where>>

Phases == {"none", "queued", "claimed", "applied", "rejected", "unknown"}

Init == /\ phase = "none"
        /\ pc = [h \in Handlers |-> "idle"]
        /\ seen = [h \in Handlers |-> "none"]
        /\ token = [h \in Handlers |-> 0]
        /\ effects = 0 /\ listed = FALSE
        /\ cred = 1 /\ opcred = 0 /\ sentcred = {}
        /\ crashes = 0
        \* the last definitive verdict a client heard: "none" or "rejected".
        /\ told = "none"
        \* the repository is listed; what each handler read of that; whether a
        \* handler answers a client (or is startup recovery, which shows no
        \* one anything); and whether a client was shown what it may not see.
        /\ allowed = TRUE /\ auth = [h \in Handlers |-> TRUE]
        /\ client = [h \in Handlers |-> TRUE] /\ leaked = FALSE
        \* the configured API address, the one the write was recorded at, and
        \* the one each handler read.
        /\ api = 1 /\ opapi = 0 /\ where = [h \in Handlers |-> 0]

Free == \A g \in Handlers : pc[g] = "idle"

\* a request with the operation id takes the lock, loads the record and
\* reads the settings: the token it compares is the token it sends with.
Acquire(h) == /\ pc[h] = "idle" /\ (Bug = "nolock" \/ Free)
              /\ pc' = [pc EXCEPT ![h] = "held"]
              /\ seen' = [seen EXCEPT ![h] = phase]
              /\ token' = [token EXCEPT ![h] = cred]
              /\ auth' = [auth EXCEPT ![h] = allowed]
              /\ where' = [where EXCEPT ![h] = api]
              /\ \E c \in BOOLEAN : client' = [client EXCEPT ![h] = c]
              /\ UNCHANGED <<phase, effects, listed, cred, opcred, sentcred, crashes, told,
                             allowed, leaked, api, opapi>>

\* the credential a handler read is the one the record holds: the token and
\* the API address it is sent to.
Scope(h) == token[h] = opcred /\ (where[h] = opapi \/ Bug = "dest")
\* the settings a handler read do not authorize the record it loaded.
Denied(h) == seen[h] # "none" /\ ~(auth[h] /\ Scope(h))
\* a client's request on a denied record goes no further than the denial.
Go(h) == ~client[h] \/ ~Denied(h) \/ Bug = "status"
\* the handler's answer shows a client the record's status.
Show(h) == leaked' = (leaked \/ (client[h] /\ Denied(h)))

\* the denial: a queued write is rejected, since nothing was sent; any other
\* is withheld with an answer a client does not take for a refusal. A claim
\* found under the lock still means its dispatcher died.
Deny(h) == /\ pc[h] = "held" /\ client[h] /\ Denied(h) /\ Bug # "status"
           /\ CASE seen[h] = "queued" -> phase' = "rejected" /\ told' = "rejected"
                [] seen[h] = "claimed" -> phase' = "unknown" /\ UNCHANGED told
                [] OTHER -> UNCHANGED <<phase, told>>
           /\ pc' = [pc EXCEPT ![h] = "idle"]
           /\ UNCHANGED <<seen, token, effects, listed, cred, opcred, sentcred, crashes,
                          allowed, auth, client, leaked, api, opapi, where>>

\* the first request records the intent and the submitting credential.
Record(h) == /\ pc[h] = "held" /\ seen[h] = "none"
             /\ phase' = "queued" /\ opcred' = token[h] /\ opapi' = where[h]
             /\ seen' = [seen EXCEPT ![h] = "queued"]
             /\ UNCHANGED <<pc, token, effects, listed, cred, sentcred, crashes, told,
                            allowed, auth, client, leaked, api, where>>

\* a new credential or API address never sends a queued write; nothing
\* was sent.
RejectCredential(h) == /\ pc[h] = "held" /\ seen[h] = "queued" /\ Go(h)
                       /\ ~Scope(h) /\ Bug # "cred"
                       /\ phase' = "rejected" /\ pc' = [pc EXCEPT ![h] = "idle"]
                       /\ told' = "rejected"
                       /\ UNCHANGED <<seen, token, effects, listed, cred, opcred, sentcred, crashes,
                                      allowed, auth, client, leaked, api, opapi, where>>

\* the claim is durable before anything leaves. It acts on the record as the
\* handler loaded it: the lock is what keeps that copy current.
Claim(h) == /\ pc[h] = "held" /\ seen[h] = "queued" /\ Go(h)
            /\ (Scope(h) \/ Bug = "cred")
            /\ phase' = "claimed" /\ pc' = [pc EXCEPT ![h] = "claimed"]
            /\ seen' = [seen EXCEPT ![h] = "claimed"]
            /\ UNCHANGED <<token, effects, listed, cred, opcred, sentcred, crashes, told,
                           allowed, auth, client, leaked, api, opapi, where>>

\* the one request to GitHub, never repeated by the dispatcher.
Send(h) == /\ pc[h] = "claimed"
           /\ pc' = [pc EXCEPT ![h] = "sent"]
           /\ sentcred' = sentcred \cup {IF Bug = "reread" THEN <<cred, api>>
                                                            ELSE <<token[h], where[h]>>}
           /\ UNCHANGED <<phase, seen, token, effects, listed, cred, opcred, crashes, told,
                          allowed, auth, client, leaked, api, opapi, where>>

\* GitHub answers: applied, refused, or the reply is lost after or before
\* GitHub applied it. Effects are bounded only to keep the model finite.
Reply(h) == /\ pc[h] = "sent" /\ effects < 3
            /\ \/ /\ phase' = "applied" /\ effects' = effects + 1
               \/ /\ phase' = "rejected" /\ effects' = effects
               \/ /\ phase' = "unknown" /\ effects' \in {effects, effects + 1}
            /\ pc' = [pc EXCEPT ![h] = "held"]
            /\ seen' = [seen EXCEPT ![h] = phase']
            /\ UNCHANGED <<token, listed, cred, opcred, sentcred, crashes, told,
                           allowed, auth, client, leaked, api, opapi, where>>

\* a claim loaded by a holder of the lock: its dispatcher died.
Recover(h) == /\ pc[h] = "held" /\ seen[h] = "claimed" /\ Go(h)
              /\ LET next == IF Bug = "recover" THEN "queued" ELSE "unknown" IN
                 /\ phase' = next /\ seen' = [seen EXCEPT ![h] = next]
              /\ UNCHANGED <<pc, token, effects, listed, cred, opcred, sentcred, crashes, told,
                             allowed, auth, client, leaked, api, opapi, where>>

\* look for the marker by the same account; only positive evidence counts.
\* The search reads only a repository that is listed, under the credential
\* and at the address the write was recorded with: another address may hold
\* another copy, with its own markers.
Reconcile(h) == /\ pc[h] = "held" /\ seen[h] = "unknown" /\ Go(h)
                /\ phase' = IF effects >= 1 /\ listed /\ auth[h] /\ Scope(h) THEN "applied"
                            ELSE IF Bug = "requeue" THEN "queued" ELSE "unknown"
                /\ pc' = [pc EXCEPT ![h] = "idle"] /\ Show(h)
                /\ UNCHANGED <<seen, token, effects, listed, cred, opcred, sentcred, crashes, told,
                               allowed, auth, client, api, opapi, where>>

\* the read before an edit is sent fails. A refusal rejects the record and
\* tells the client; anything else leaves it queued and answers 503, which
\* the client does not take for a refusal. It follows the credential check.
CheckRefused(h) == /\ pc[h] = "held" /\ seen[h] = "queued" /\ Go(h) /\ Scope(h)
                   /\ phase' = IF Bug = "abort" THEN phase ELSE "rejected"
                   /\ pc' = [pc EXCEPT ![h] = "idle"] /\ told' = "rejected"
                   /\ UNCHANGED <<seen, token, effects, listed, cred, opcred, sentcred, crashes,
                                  allowed, auth, client, leaked, api, opapi, where>>
CheckFailed(h) == /\ pc[h] = "held" /\ seen[h] = "queued" /\ Go(h) /\ Scope(h)
                  /\ pc' = [pc EXCEPT ![h] = "idle"]
                  /\ UNCHANGED <<phase, seen, token, effects, listed, cred, opcred, sentcred,
                                 crashes, told, allowed, auth, client, leaked, api, opapi, where>>

Release(h) == /\ pc[h] = "held" /\ seen[h] \in {"applied", "rejected"} /\ Go(h)
              /\ pc' = [pc EXCEPT ![h] = "idle"] /\ Show(h)
              /\ UNCHANGED <<phase, seen, token, effects, listed, cred, opcred, sentcred,
                             crashes, told, allowed, auth, client, api, opapi, where>>

\* GitHub's list starts to show what it applied.
Index == /\ effects >= 1 /\ ~listed /\ listed' = TRUE
         /\ UNCHANGED <<phase, pc, seen, token, effects, cred, opcred, sentcred, crashes, told,
                        allowed, auth, client, leaked, api, opapi, where>>

\* the operator replaces the token, once.
Rotate == /\ cred = 1 /\ cred' = 2
          /\ UNCHANGED <<phase, pc, seen, token, effects, listed, opcred, sentcred, crashes, told,
                         allowed, auth, client, leaked, api, opapi, where>>

\* the operator points api_url at another address, once.
Retarget == /\ api = 1 /\ api' = 2
            /\ UNCHANGED <<phase, pc, seen, token, effects, listed, cred, opcred, sentcred,
                           crashes, told, allowed, auth, client, leaked, opapi, where>>

\* the operator removes the repository from the list, or adds it back.
Configure == /\ allowed' = ~allowed
             /\ UNCHANGED <<phase, pc, seen, token, effects, listed, cred, opcred, sentcred,
                            crashes, told, auth, client, leaked, api, opapi, where>>

\* the server dies: every handler is gone, the disk stays, and a request on
\* the wire may still be applied.
Crash == LET onWire == Cardinality({h \in Handlers : pc[h] = "sent"}) IN
         /\ crashes < MaxCrashes /\ effects + onWire <= 3
         /\ crashes' = crashes + 1
         /\ pc' = [h \in Handlers |-> "idle"]
         /\ effects' \in effects .. (effects + onWire)
         /\ UNCHANGED <<phase, seen, token, listed, cred, opcred, sentcred, told,
                        allowed, auth, client, leaked, api, opapi, where>>

Next == \/ \E h \in Handlers : \/ Acquire(h) \/ Record(h) \/ RejectCredential(h)
                               \/ Claim(h) \/ Send(h) \/ Reply(h) \/ Recover(h)
                               \/ Reconcile(h) \/ Release(h) \/ Deny(h)
                               \/ CheckRefused(h) \/ CheckFailed(h)
        \/ Index \/ Rotate \/ Retarget \/ Configure \/ Crash

Spec == Init /\ [][Next]_vars

TypeOK == /\ phase \in Phases
          /\ pc \in [Handlers -> {"idle", "held", "claimed", "sent"}]
          /\ effects \in 0..3
          /\ allowed \in BOOLEAN /\ leaked \in BOOLEAN

Safe == /\ effects <= 1
        /\ (phase = "applied" => effects = 1)
        /\ (phase = "rejected" => effects = 0)
        /\ sentcred \subseteq {<<opcred, opapi>>}
        /\ (told = "rejected" => effects = 0 /\ phase = "rejected")
        /\ ~leaked

\* progress needs requests to keep arriving (a client looking again, or
\* recovery), GitHub to answer each request, and the index to catch up. The
\* read before an edit may fail again and again; strong fairness on Claim
\* says that a check retried forever does not fail forever.
Fairness == /\ \A h \in Handlers :
                 /\ WF_vars(Acquire(h)) /\ WF_vars(Record(h))
                 /\ WF_vars(RejectCredential(h)) /\ SF_vars(Claim(h))
                 /\ WF_vars(Send(h)) /\ WF_vars(Reply(h)) /\ WF_vars(Recover(h))
                 /\ WF_vars(Reconcile(h)) /\ WF_vars(Release(h)) /\ WF_vars(Deny(h))
            /\ WF_vars(Index)
FairSpec == Spec /\ Fairness

\* a recorded write ends applied, rejected or unknown...
Settles == (phase = "queued") ~> (phase \in {"applied", "rejected", "unknown"})
\* ...and an unknown one that GitHub did apply is found, unless the operator
\* removes the repository, replaces the token or moves the API address: a
\* client is then denied its status, and the search reads only a listed
\* repository under the recorded credential.
Found == (phase = "unknown" /\ effects = 1)
           ~> (phase = "applied" \/ ~allowed \/ cred # opcred \/ api # opapi)
====
