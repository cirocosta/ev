package lisp

import (
	"encoding/json"
	"fmt"
	"math"
)

type builtinID uint8

const (
	bList builtinID = iota
	bObject
	bGet
	bLen
	bAdd
	bSub
	bMul
	bDiv
	bEqual
	bLess
	bGreater
	bNot
	bCall
	bJSON
	bBool
)

var builtinNames = map[string]builtinID{
	"list": bList, "object": bObject, "get": bGet, "len": bLen,
	"+": bAdd, "-": bSub, "*": bMul, "/": bDiv,
	"=": bEqual, "<": bLess, ">": bGreater, "not": bNot,
	"call": bCall, "json": bJSON,
}

func validArity(id builtinID, count int) bool {
	switch id {
	case bList:
		return true
	case bObject:
		return count%2 == 0
	case bLen, bNot, bJSON, bBool:
		return count == 1
	default:
		return count == 2
	}
}

func (m *machine) builtin(id builtinID, count int) error {
	start := len(m.stack) - count
	args := m.stack[start:]
	value, err := m.apply(id, args)
	clear(args)
	m.stack = m.stack[:start]
	if err == nil {
		m.push(value)
	}
	return err
}

func (m *machine) apply(id builtinID, args []any) (any, error) {
	switch id {
	case bList:
		return m.list(args)
	case bObject:
		return m.object(args)
	case bGet:
		return get(args[0], args[1])
	case bLen:
		return length(args[0])
	case bNot, bBool:
		return boolean(id, args[0])
	case bEqual:
		return m.equal(args[0], args[1])
	case bCall:
		return m.call(args)
	case bJSON:
		text, ok := args[0].(string)
		if !ok {
			return nil, fmt.Errorf("json expects a string")
		}
		return m.decode([]byte(text))
	default:
		return arithmetic(id, args[0], args[1])
	}
}

func (m *machine) list(args []any) (any, error) {
	if err := m.values(len(args)); err != nil {
		return nil, err
	}
	out := make([]any, len(args))
	copy(out, args)
	return out, nil
}

func (m *machine) object(args []any) (any, error) {
	if err := m.values(len(args)); err != nil {
		return nil, err
	}
	out := make(map[string]any, len(args)/2)
	for i := 0; i < len(args); i += 2 {
		key, ok := args[i].(string)
		if !ok {
			return nil, fmt.Errorf("object keys must be strings")
		}
		if _, exists := out[key]; exists {
			return nil, fmt.Errorf("duplicate object key")
		}
		out[key] = args[i+1]
	}
	return out, nil
}

func get(container, key any) (any, error) {
	switch value := container.(type) {
	case map[string]any:
		name, ok := key.(string)
		if !ok {
			return nil, fmt.Errorf("object key must be a string")
		}
		item, exists := value[name]
		if !exists {
			return nil, fmt.Errorf("missing object key")
		}
		return item, nil
	case []any:
		index, ok := key.(float64)
		if !ok || index < 0 || index >= float64(len(value)) || math.Trunc(index) != index {
			return nil, fmt.Errorf("array index must be an in-range integer")
		}
		return value[int(index)], nil
	default:
		return nil, fmt.Errorf("get expects an object or array")
	}
}

func length(value any) (any, error) {
	switch v := value.(type) {
	case string:
		return float64(len(v)), nil
	case []any:
		return float64(len(v)), nil
	case map[string]any:
		return float64(len(v)), nil
	default:
		return nil, fmt.Errorf("len expects a string, array, or object")
	}
}

func boolean(id builtinID, value any) (any, error) {
	v, ok := value.(bool)
	if !ok {
		return nil, fmt.Errorf("expected boolean")
	}
	if id == bNot {
		v = !v
	}
	return v, nil
}

func scalar(value any) bool {
	switch value.(type) {
	case nil, bool, float64, string, json.Number:
		return true
	default:
		return false
	}
}

func (m *machine) equal(a, b any) (any, error) {
	if !scalar(a) || !scalar(b) {
		return nil, fmt.Errorf("equality accepts only scalar values")
	}
	if x, ok := a.(string); ok {
		return m.equalString(x, b)
	}

	if _, ok := a.(json.Number); ok {
		return equalNumbers(a, b), nil
	}
	if _, ok := b.(json.Number); ok {
		return equalNumbers(a, b), nil
	}
	return a == b, nil
}

func (m *machine) equalString(x string, b any) (any, error) {
	y, ok := b.(string)
	if !ok || len(x) != len(y) {
		return false, nil
	}
	if len(x) > 8<<20 {
		return nil, fmt.Errorf("string equality exceeds byte limit")
	}
	for start := 0; start < len(x); start += 64 {
		if err := m.tick(); err != nil {
			return nil, err
		}
		end := min(start+64, len(x))
		if x[start:end] != y[start:end] {
			return false, nil
		}
	}
	return true, nil
}

func arithmetic(id builtinID, left, right any) (any, error) {
	a, aOK := left.(float64)
	b, bOK := right.(float64)
	if !aOK || !bOK {
		return nil, fmt.Errorf(
			"arithmetic and ordering expect numbers in the supported safe range (absolute integer value <= 9007199254740991)",
		)
	}
	switch id {
	case bLess:
		return a < b, nil
	case bGreater:
		return a > b, nil
	case bDiv:
		if b == 0 {
			return nil, fmt.Errorf("division by zero")
		}
	}
	return calculate(id, a, b)
}

func calculate(id builtinID, a, b float64) (any, error) {
	var result float64
	switch id {
	case bAdd:
		result = a + b
	case bSub:
		result = a - b
	case bMul:
		result = a * b
	case bDiv:
		result = a / b
	}
	if math.IsInf(result, 0) || math.IsNaN(result) {
		return nil, fmt.Errorf("arithmetic result must be finite")
	}
	return result, nil
}

func (m *machine) call(args []any) (any, error) {
	name, ok := args[0].(string)
	if !ok {
		return nil, fmt.Errorf("call tool name must be a string")
	}
	if _, ok := args[1].(map[string]any); !ok {
		return nil, fmt.Errorf("call arguments must be an object")
	}
	if m.host == nil {
		return nil, fmt.Errorf("tool calls are unavailable")
	}
	if m.limits.Calls == 0 {
		return nil, fmt.Errorf("tool call limit exceeded; split the workflow")
	}
	encoded, err := m.encode(args[1])
	if err != nil {
		return nil, err
	}
	if err := m.ctx.Err(); err != nil {
		return nil, err
	}
	m.limits.Calls--
	result, err := m.host(m.ctx, name, encoded)
	if err != nil {
		return nil, fmt.Errorf("tool call: %w", err)
	}
	return m.decode(result)
}

// decode accepts exactly one JSON value and does not share host-owned objects.
func (m *machine) decode(raw json.RawMessage) (any, error) {
	if err := m.ctx.Err(); err != nil {
		return nil, err
	}
	if err := m.bytes(len(raw)); err != nil {
		return nil, err
	}
	return m.decodePreflight(raw)
}
