; one search, then every match read in one deferred batch.
(defn heading (reply)
  (get (split (get reply "data" "content") "\n") 0))
(let paths (get (call "glob_files" {"pattern": "notes/*.md"}) "data" "matches")
     replies (resolve (map path paths (defer "read_file" {"path": path})))
     (map reply replies (heading reply)))
