package lisp

import (
	"bytes"
	"encoding/json"
	"fmt"
	"math"
	"strconv"
	"unicode/utf8"
)

// preflight counts tokens before the standard decoder can allocate a tree.
func (m *machine) preflight(raw []byte) (bool, error) {
	scan := jsonScan{}
	for scan.index < len(raw) {
		if err := m.ctx.Err(); err != nil {
			return false, err
		}
		if err := scan.advance(m, raw); err != nil {
			return false, err
		}
	}
	return scan.preserved, nil
}

type jsonScan struct {
	index, depth int
	preserved    bool
}

func (s *jsonScan) advance(m *machine, raw []byte) error {
	c := raw[s.index]
	switch c {
	case ' ', '\n', '\r', '\t', ':', ',':
		s.index++
		return nil
	case '}', ']':
		s.depth--
		s.index++
		return nil
	case '{', '[':
		s.depth++
	}
	if s.depth > maxDepth {
		return fmt.Errorf("JSON exceeds nesting limit")
	}
	if err := m.values(1); err != nil {
		return err
	}
	end, err := m.scanToken(raw, s.index)
	if err != nil {
		return err
	}
	keep, err := preserveToken(raw[s.index:end])
	s.preserved = s.preserved || keep
	s.index = end
	return err
}

func preserveToken(token []byte) (bool, error) {
	c := token[0]
	if c != '-' && (c < '0' || c > '9') {
		return false, nil
	}
	f, err := strconv.ParseFloat(string(token), 64)
	if err != nil {
		return false, fmt.Errorf("invalid or non-finite JSON number")
	}
	if math.Abs(f) <= 9007199254740991 {
		return false, nil
	}
	n, err := parseNumber(string(token))
	_, keep := n.(json.Number)
	return keep, err
}

func (m *machine) scanToken(raw []byte, start int) (int, error) {
	switch raw[start] {
	case '{', '[':
		return start + 1, nil
	case '"':
		return m.scanString(raw, start)
	}
	for i := start + 1; i < len(raw); i++ {
		if err := m.scanCheck(i); err != nil {
			return 0, err
		}
		if bytes.IndexByte([]byte(" \n\r\t,:]}{"), raw[i]) >= 0 {
			return i, nil
		}
	}
	return len(raw), nil
}

func (m *machine) scanCheck(index int) error {
	if index%4096 == 0 {
		return m.ctx.Err()
	}
	return nil
}

func (m *machine) scanString(raw []byte, start int) (int, error) {
	escaped := false
	for i := start + 1; i < len(raw); i++ {
		if err := m.scanCheck(i); err != nil {
			return 0, err
		}
		if raw[i] == '"' && !escaped {
			return i + 1, nil
		}
		escaped = raw[i] == '\\' && !escaped
	}
	return len(raw), nil
}

func (m *machine) decodePreflight(raw []byte) (any, error) {
	preserved, err := m.preflight(raw)
	if err != nil {
		return nil, err
	}
	if !utf8.Valid(raw) {
		return nil, fmt.Errorf("JSON must be valid UTF-8")
	}
	var value any
	if !preserved {
		err = json.Unmarshal(raw, &value)
	} else {
		decoder := json.NewDecoder(bytes.NewReader(raw))
		decoder.UseNumber()
		// validate the complete input before decoding with UseNumber.
		if !json.Valid(raw) {
			return nil, fmt.Errorf("invalid JSON")
		}
		err = decoder.Decode(&value)
		if err == nil {
			value, err = normalizeNumbers(value)
		}
	}
	if err != nil {
		return nil, fmt.Errorf("invalid JSON: %w", err)
	}
	return value, nil
}

func normalizeNumbers(value any) (any, error) {
	switch v := value.(type) {
	case json.Number:
		return parseNumber(string(v))
	case []any:
		for i, x := range v {
			n, err := normalizeNumbers(x)
			if err != nil {
				return nil, err
			}
			v[i] = n
		}
	case map[string]any:
		return normalizeObject(v)
	}
	return value, nil
}

func normalizeObject(v map[string]any) (any, error) {
	for k, x := range v {
		n, err := normalizeNumbers(x)
		if err != nil {
			return nil, err
		}
		v[k] = n
	}
	return v, nil
}

func (m *machine) encode(value any) (json.RawMessage, error) {
	size, err := m.inspect(value, 0)
	if err != nil {
		return nil, err
	}
	if err = m.bytes(size); err != nil {
		return nil, err
	}
	return json.Marshal(value)
}

// inspect charges each visit, including repeated expansion of shared subtrees.
func (m *machine) inspect(value any, depth int) (int, error) {
	if err := m.ctx.Err(); err != nil {
		return 0, err
	}
	if depth > maxDepth {
		return 0, fmt.Errorf("JSON exceeds nesting limit")
	}
	if err := m.values(1); err != nil {
		return 0, err
	}
	switch v := value.(type) {
	case string:
		return m.stringSize(v)
	case []any:
		return m.inspectArray(v, depth)
	case map[string]any:
		return m.inspectObject(v, depth)
	case nil:
		return 4, nil
	case bool:
		if v {
			return 4, nil
		}
		return 5, nil
	case float64:
		return floatJSONSize(v)
	case json.Number:
		return len(v), nil
	default:
		return 0, fmt.Errorf("unsupported JSON value")
	}
}

func (m *machine) stringSize(text string) (int, error) {
	size := 2
	nextCheck := 0
	for i := 0; i < len(text); {
		if i >= nextCheck {
			nextCheck = i + 4096
			if err := m.ctx.Err(); err != nil {
				return 0, err
			}
		}
		n, width := escapedSize(text[i:])
		size += n
		i += width
	}
	return size, nil
}

func escapedSize(text string) (int, int) {
	c := text[0]
	switch c {
	case '"', '\\', '\n', '\r', '\t', '\b', '\f':
		return 2, 1
	case '<', '>', '&':
		return 6, 1
	}
	if c < 32 {
		return 6, 1
	}
	if c < utf8.RuneSelf {
		return 1, 1
	}
	r, n := utf8.DecodeRuneInString(text)
	if r == '\u2028' || r == '\u2029' {
		return 6, n
	}
	if r == utf8.RuneError && n == 1 {
		return 6, 1
	}
	return n, n
}

func (m *machine) inspectArray(values []any, depth int) (int, error) {
	size := 2
	for i, value := range values {
		n, err := m.inspect(value, depth+1)
		if err != nil {
			return 0, err
		}
		size += n
		if i > 0 {
			size++
		}
		if size > m.limits.Bytes {
			return 0, fmt.Errorf("byte limit exceeded while traversing JSON")
		}
	}
	return size, nil
}

func (m *machine) inspectObject(values map[string]any, depth int) (int, error) {
	size := 2
	first := true
	for key, value := range values {
		k, err := m.inspect(key, depth+1)
		if err != nil {
			return 0, err
		}
		n, err := m.inspect(value, depth+1)
		if err != nil {
			return 0, err
		}
		size += k + n + 1
		if !first {
			size++
		}
		first = false
		if size > m.limits.Bytes {
			return 0, fmt.Errorf("byte limit exceeded while traversing JSON")
		}
	}
	return size, nil
}

// floatJSONSize mirrors encoding/json's ES6 number formatting without allocating.
func floatJSONSize(value float64) (int, error) {
	if math.IsInf(value, 0) || math.IsNaN(value) {
		return 0, fmt.Errorf("number must be finite")
	}
	format := byte('f')
	abs := math.Abs(value)
	if abs != 0 && (abs < 1e-6 || abs >= 1e21) {
		format = 'e'
	}
	var buffer [32]byte
	raw := strconv.AppendFloat(buffer[:0], value, format, -1, 64)
	size := len(raw)
	if format == 'e' && raw[size-3] == '-' && raw[size-2] == '0' {
		size--
	}
	return size, nil
}
