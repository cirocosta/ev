; recursion that never stops ends at the call depth limit.
(defn count (n) (+ 1 (count (- n 1))))
(count 3)
