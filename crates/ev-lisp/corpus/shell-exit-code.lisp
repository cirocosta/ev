; a nonzero exit does not fail the call, so it returns with what was parsed.
(let d (get (call "shell" {"command": "grep -c ERROR app.log; exit 3"}) "data")
     {"exit_code": (get d "exit_code")
      "errors": (num (get (split (get d "output") "\n") 0))})
