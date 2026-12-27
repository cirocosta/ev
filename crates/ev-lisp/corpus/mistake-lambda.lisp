; functions are not values: map takes a name, an array and an expression.
(map (lambda (row) (get row "n")) [{"n": 1} {"n": 2}])
