// Package lisp compiles ev's small, JSON-oriented tool orchestration language.
package lisp

import (
	"encoding/json"
	"fmt"
	"strconv"
	"strings"
	"unicode/utf8"
)

const (
	maxSource = 64 << 10
	maxDepth  = 128
	maxCode   = 32 << 10
)

type opcode uint8

const (
	opConst opcode = iota
	opLoad
	opStore
	opClear
	opDrop
	opJump
	opBranch
	opAnd
	opOr
	opBuiltin
	opIter
	opNext
)

type instruction struct {
	op   opcode
	a, b int
	pos  int
}

// Program is immutable compiled code, safe for concurrent runs with separate hosts.
// Constants are scalars; no mutable collection belongs to the program.
type Program struct {
	code      []instruction
	constants []any
	source    string
	slots     int
}

type binding struct {
	name string
	slot int
}

type compiler struct {
	program    Program
	pos, depth int
	bindings   []binding
}

// Compile accepts one expression. Use do to sequence expressions.
func Compile(source string) (*Program, error) {
	if len(source) > maxSource {
		return nil, fmt.Errorf("source exceeds %d bytes", maxSource)
	}
	if !utf8.ValidString(source) {
		return nil, fmt.Errorf("source must be valid UTF-8")
	}
	c := compiler{program: Program{source: source}}
	if err := c.expression(); err != nil {
		return nil, err
	}
	c.space()
	if c.pos != len(source) {
		return nil, c.fail(c.pos, "expected exactly one expression")
	}
	if len(c.program.code) > maxCode {
		return nil, c.fail(c.pos, "program exceeds instruction limit")
	}
	return &c.program, nil
}

func sourceError(source string, pos int, err error) error {
	prefix := source[:pos]
	line := strings.Count(prefix, "\n") + 1
	column := utf8.RuneCountInString(prefix[strings.LastIndexByte(prefix, '\n')+1:]) + 1
	return fmt.Errorf("%d:%d: %w", line, column, err)
}

func (c *compiler) fail(pos int, message string) error {
	return sourceError(c.program.source, pos, fmt.Errorf("%s", message))
}

func (c *compiler) space() {
	for c.pos < len(c.program.source) {
		b := c.program.source[c.pos]
		if b == ';' {
			end := strings.IndexByte(c.program.source[c.pos:], '\n')
			if end < 0 {
				c.pos = len(c.program.source)
				return
			}
			c.pos += end + 1
			continue
		}
		if !white(b) {
			return
		}
		c.pos++
	}
}

func white(b byte) bool { return b == ' ' || b == '\n' || b == '\r' || b == '\t' }

func delimiter(b byte) bool { return white(b) || b == '(' || b == ')' || b == '"' || b == ';' }

func (c *compiler) token() string {
	c.space()
	start := c.pos
	for c.pos < len(c.program.source) && !delimiter(c.program.source[c.pos]) {
		c.pos++
	}
	return c.program.source[start:c.pos]
}

func (c *compiler) emit(op opcode, a, b, pos int) int {
	i := len(c.program.code)
	c.program.code = append(c.program.code, instruction{op: op, a: a, b: b, pos: pos})
	return i
}

func (c *compiler) expression() error {
	c.space()
	pos := c.pos
	if pos == len(c.program.source) {
		return c.fail(pos, "expected expression")
	}
	if c.depth >= maxDepth || len(c.program.code) >= maxCode {
		return c.fail(pos, "program exceeds nesting or instruction limit")
	}
	c.depth++
	defer func() { c.depth-- }()
	switch c.program.source[pos] {
	case '(':
		c.pos++
		return c.form(pos)
	case '"':
		return c.stringLiteral(pos)
	case ')':
		return c.fail(pos, "unexpected closing parenthesis")
	default:
		return c.atom(pos)
	}
}

func (c *compiler) constant(value any, pos int) {
	c.emit(opConst, len(c.program.constants), 0, pos)
	c.program.constants = append(c.program.constants, value)
}

func (c *compiler) stringLiteral(pos int) error {
	c.pos++
	for c.pos < len(c.program.source) {
		b := c.program.source[c.pos]
		c.pos++
		if b == '\\' {
			if c.pos < len(c.program.source) {
				c.pos++
			}
			continue
		}
		if b == '"' {
			return c.finishString(pos)
		}
	}
	return c.fail(pos, "unterminated string")
}

func (c *compiler) finishString(pos int) error {
	var value string
	if err := json.Unmarshal([]byte(c.program.source[pos:c.pos]), &value); err != nil {
		return c.fail(pos, "invalid JSON string: "+err.Error())
	}
	c.constant(value, pos)
	return nil
}

func (c *compiler) atom(pos int) error {
	name := c.token()
	switch name {
	case "true":
		c.constant(true, pos)
	case "false":
		c.constant(false, pos)
	case "null":
		c.constant(nil, pos)
	default:
		return c.numberOrVariable(name, pos)
	}
	return nil
}

func (c *compiler) numberOrVariable(name string, pos int) error {
	if _, err := strconv.ParseFloat(name, 64); err == nil {
		number, err := parseNumber(name)
		if err != nil {
			return c.fail(pos, err.Error())
		}
		c.constant(number, pos)
		return nil
	}
	for i := len(c.bindings) - 1; i >= 0; i-- {
		if c.bindings[i].name == name {
			c.emit(opLoad, c.bindings[i].slot, 0, pos)
			return nil
		}
	}
	return c.fail(pos, "unknown variable "+strconv.Quote(name))
}

func (c *compiler) form(pos int) error {
	name := c.token()
	var err error
	switch name {
	case "do":
		err = c.sequence(pos)
	case "let":
		err = c.let(pos)
	case "if", "and", "or":
		err = c.branch(name, pos)
	case "map", "filter":
		err = c.iteration(name, pos)
	default:
		err = c.builtin(name, pos)
	}
	if err != nil {
		return err
	}
	return c.close()
}

func (c *compiler) closing() bool {
	c.space()
	return c.pos < len(c.program.source) && c.program.source[c.pos] == ')'
}

func (c *compiler) close() error {
	if !c.closing() {
		return c.fail(c.pos, "expected closing parenthesis; check form arity")
	}
	c.pos++
	return nil
}

func (c *compiler) sequence(pos int) error {
	if c.closing() {
		return c.fail(pos, "expected at least one body expression")
	}
	if err := c.expression(); err != nil {
		return err
	}
	for !c.closing() {
		c.emit(opDrop, 0, 0, pos)
		if err := c.expression(); err != nil {
			return err
		}
	}
	return nil
}

func (c *compiler) name() (string, error) {
	c.space()
	pos := c.pos
	name := c.token()
	if name == "" || name == "true" || name == "false" || name == "null" {
		return "", c.fail(pos, "expected variable name")
	}
	if _, err := strconv.ParseFloat(name, 64); err == nil {
		return "", c.fail(pos, "expected variable name, not number")
	}
	return name, nil
}

func (c *compiler) bind(name string) int {
	slot := c.program.slots
	c.program.slots++
	c.bindings = append(c.bindings, binding{name: name, slot: slot})
	return slot
}

func (c *compiler) let(pos int) error {
	name, err := c.name()
	if err != nil {
		return err
	}
	if err := c.expression(); err != nil {
		return err
	}
	count := len(c.bindings)
	slot := c.bind(name)
	c.emit(opStore, slot, 0, pos)
	err = c.sequence(pos)
	c.emit(opClear, slot, 0, pos)
	c.bindings = c.bindings[:count]
	return err
}

func (c *compiler) branch(name string, pos int) error {
	if err := c.expression(); err != nil {
		return err
	}
	op := map[string]opcode{"if": opBranch, "and": opAnd, "or": opOr}[name]
	jump := c.emit(op, 0, 0, pos)
	if err := c.expression(); err != nil {
		return err
	}
	if name != "if" {
		// validate the evaluated right operand even when it ends the program.
		c.emit(opBuiltin, int(bBool), 1, pos)
		c.program.code[jump].a = len(c.program.code)
		return nil
	}
	end := c.emit(opJump, 0, 0, pos)
	c.program.code[jump].a = len(c.program.code)
	if err := c.expression(); err != nil {
		return err
	}
	c.program.code[end].a = len(c.program.code)
	return nil
}

func (c *compiler) iteration(name string, pos int) error {
	nameVar, err := c.name()
	if err != nil {
		return err
	}
	if err := c.expression(); err != nil {
		return err
	}
	count := len(c.bindings)
	slot := c.bind(nameVar)
	start := c.emit(opIter, slot, 0, pos)
	if name == "filter" {
		c.program.code[start].a = -slot - 1
	}
	err = c.expression()
	c.bindings = c.bindings[:count]
	if err != nil {
		return err
	}
	c.emit(opNext, start+1, 0, pos)
	c.program.code[start].b = len(c.program.code)
	return nil
}

func (c *compiler) builtin(name string, pos int) error {
	id, ok := builtinNames[name]
	if !ok {
		return c.fail(pos, "unknown form "+strconv.Quote(name))
	}
	args := 0
	for !c.closing() {
		if err := c.expression(); err != nil {
			return err
		}
		args++
	}
	if !validArity(id, args) {
		return c.fail(pos, "invalid arity for "+name)
	}
	c.emit(opBuiltin, int(id), args, pos)
	return nil
}
