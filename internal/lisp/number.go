package lisp

import (
	"encoding/json"
	"fmt"
	"math"
	"math/big"
	"strconv"
)

func parseNumber(text string) (any, error) {
	if !json.Valid([]byte(text)) || len(text) == 0 ||
		(text[0] != '-' && (text[0] < '0' || text[0] > '9')) {
		return nil, fmt.Errorf("invalid JSON number")
	}
	n, err := strconv.ParseFloat(text, 64)
	if err != nil || math.IsInf(n, 0) || math.IsNaN(n) {
		return nil, fmt.Errorf("number must be finite")
	}
	if math.Abs(n) > 9007199254740991 {
		r, ok := new(big.Rat).SetString(text)
		if ok && r.IsInt() {
			return json.Number(text), nil
		}
	}
	return n, nil
}

func numberRat(value any) *big.Rat {
	switch v := value.(type) {
	case json.Number:
		r, _ := new(big.Rat).SetString(string(v))
		return r
	case float64:
		return new(big.Rat).SetFloat64(v)
	}
	return nil
}

func equalNumbers(a, b any) bool {
	x, y := numberRat(a), numberRat(b)
	return x != nil && y != nil && x.Cmp(y) == 0
}
