; try-call continues past a read that fails and reports which one did.
(let paths ["notes/a.md" "notes/missing.md" "notes/c.md"]
     tries (map path paths
                (assoc (try-call "read_file" {"path": path}) "path" path))
     {"lines": (sum try (filter try tries (get try "ok"))
                    (get try "data" "total_lines"))
      "failed": (map try (filter try tries (not (get try "ok")))
                     (get try "path"))})
