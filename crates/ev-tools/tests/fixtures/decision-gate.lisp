; test fixture: probe is an inert host stub, not an ev tool.
; a judgment selects a branch, but does not authorize its effects.
(let reply
       (call "decide" {
         "state": "Requested pytest at revision x. Evidence: 8 passed, exit 0, revision x."
         "questions": [{
           "id": "route"
           "type": "choice"
           "instructions": "Classify only the supplied verification evidence."
           "options": [
             {"id": "passing" "description": "The requested verification passed."}
             {"id": "failing" "description": "The requested verification failed."}
             {"id": "unknown" "description": "The result is not established."}
           ]
         }]
       })
     answer (get reply "data" "answers" "route")
     (if (and (= (get answer "choice") "passing")
              (>= (get-or answer "confidence" 0) 0.8))
         (call "probe" {"action": "follow-up"})
         "abstain"))
