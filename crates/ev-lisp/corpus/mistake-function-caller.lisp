(defn cents (row) (* 100 (get row "amount")))
{"paid": (sum r [{"amount": 1}] (cents r)) "open": (sum r [{"amt": 2}] (cents r))}
