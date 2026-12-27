; functions may call one another, whatever their order.
(defn even (n) (if (= n 0) true (odd (- n 1))))
(defn odd (n) (if (= n 0) false (even (- n 1))))
(map n [0 7 10 501] (even n))
