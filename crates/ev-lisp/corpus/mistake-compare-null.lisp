; = takes scalars: an object compared with null is an error, not false.
(let rows (json (get (call "read_file" {"path": "ledger.json"}) "data" "content"))
     (filter row rows (not (= row null))))
