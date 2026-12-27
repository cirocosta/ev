; a ledger's totals per region, largest first.
(let rows (json (get (call "read_file" {"path": "ledger.json"}) "data" "content"))
     groups (group-by row rows (get row "region"))
     totals (map key (keys groups)
                 [key (sum row (get groups key) (get row "cents"))])
     (sort-by pair totals (- (get pair 1))))
