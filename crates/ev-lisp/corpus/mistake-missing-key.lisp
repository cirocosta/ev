; get fails on a key that is absent; the read before it already happened.
(let rows (json (get (call "read_file" {"path": "ledger.json"}) "data" "content"))
     (sum row rows (get row "amount")))
