; a CSV's columns by header name; every cell is a string.
(let rows (get (call "read_file" {"path": "ledger.csv" "format": "csv_header"}) "data" "rows")
     paid (filter row rows (= (get row "value" "status") "paid"))
     {"rows": (len rows)
      "paid": (len paid)
      "total": (round (sum row paid (num (get row "value" "amount"))) 2)})
