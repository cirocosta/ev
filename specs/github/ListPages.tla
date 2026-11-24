---- MODULE ListPages ----
\* A list of issues or pull requests on the phone, as GitHub.ListModel in
\* apps/ios/EvKit/Sources/EvKit/GitHubFlows.swift keeps it. Opening a query
\* or refreshing starts a generation; a next page is asked for only when no
\* request is in flight. Answers of older requests arrive late, in any order.
\* A known denial clears what was shown.
\*
\* Promise: every row shown belongs to the query and generation on screen,
\* in page order, and nothing stays shown after a denial.
\*
\* Bug: "none" applies only the answer to the ticket in flight; "query"
\* applies any answer for the query on screen.
EXTENDS Naturals, Sequences
CONSTANTS Queries, Bug, MaxGeneration, Pages
VARIABLES query, generation, inflight, sent, rows, next, denied
vars == <<query, generation, inflight, sent, rows, next, denied>>

None == <<>>

Init == /\ query = None /\ generation = 0 /\ inflight = None
        /\ sent = {} /\ rows = <<>> /\ next = 0 /\ denied = FALSE

Open(q) == /\ generation < MaxGeneration
           /\ query' = q /\ generation' = generation + 1
           /\ inflight' = <<q, generation + 1, 1>>
           /\ sent' = sent \cup {<<q, generation + 1, 1>>}
           /\ rows' = <<>> /\ next' = 0 /\ denied' = FALSE

Refresh == /\ query # None /\ Open(query)

More == /\ query # None /\ inflight = None /\ next > 0
        /\ inflight' = <<query, generation, next>>
        /\ sent' = sent \cup {<<query, generation, next>>}
        /\ UNCHANGED <<query, generation, rows, next, denied>>

Accepts(t) == IF Bug = "query" THEN t[1] = query ELSE t = inflight

\* an answer: a page, a failure that keeps the rows, or a denial.
Answer(t, outcome) ==
    /\ t \in sent /\ sent' = sent \ {t}
    /\ IF Accepts(t)
       THEN /\ inflight' = IF t = inflight THEN None ELSE inflight
            /\ CASE outcome = "page" ->
                      /\ rows' = Append(rows, t)
                      /\ next' = IF t[3] < Pages THEN t[3] + 1 ELSE 0
                      /\ UNCHANGED denied
                 [] outcome = "failed" ->
                      /\ next' = t[3] /\ UNCHANGED <<rows, denied>>
                 [] OTHER ->
                      /\ rows' = <<>> /\ next' = 0 /\ denied' = TRUE
       ELSE UNCHANGED <<inflight, rows, next, denied>>
    /\ UNCHANGED <<query, generation>>

Next == \/ \E q \in Queries : Open(q)
        \/ Refresh \/ More
        \/ \E t \in sent, o \in {"page", "failed", "denied"} : Answer(t, o)

Spec == Init /\ [][Next]_vars

Safe == /\ \A i \in 1..Len(rows) : rows[i] = <<query, generation, i>>
        /\ (denied => rows = <<>>)
====
