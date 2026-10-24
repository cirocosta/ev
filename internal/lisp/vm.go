package lisp

import (
	"context"
	"encoding/json"
	"fmt"
)

// Host executes one tool through the caller's permission and audit boundary.
// Calls are serial, never retried, and must honor ctx. Results must be JSON.
type Host func(ctx context.Context, name string, args json.RawMessage) (json.RawMessage, error)

// Limits bounds logical work, not the Go heap or a misbehaving host callback.
// Zero fields use defaults; negative fields are invalid.
type Limits struct {
	Steps  int
	Values int
	Bytes  int
	Calls  int
}

func (l Limits) defaults() (Limits, error) {
	fields := []*int{&l.Steps, &l.Values, &l.Bytes, &l.Calls}
	defaults := []int{1_000_000, 100_000, 8 << 20, 32}
	for i, field := range fields {
		if *field < 0 {
			return l, fmt.Errorf("limits must not be negative")
		}
		if *field == 0 {
			*field = defaults[i]
		}
	}
	return l, nil
}

type iterator struct {
	items       []any
	out         []any
	index, slot int
	filter      bool
}

type machine struct {
	ctx    context.Context
	host   Host
	limits Limits
	stack  []any
	locals []any
	loops  []iterator
	pc     int
}

// Run evaluates compiled code with fresh state and returns its final value as JSON.
// Completed host effects survive later errors; a failed run must not be auto-retried.
func (p *Program) Run(ctx context.Context, host Host, limits Limits) (json.RawMessage, error) {
	if p == nil || len(p.code) == 0 {
		return nil, fmt.Errorf("program is not compiled")
	}
	limits, err := limits.defaults()
	if err != nil {
		return nil, err
	}
	m := machine{
		ctx: ctx, host: host, limits: limits,
		locals: make([]any, p.slots), stack: make([]any, 0, min(len(p.code), 32)),
	}
	for m.pc < len(p.code) {
		ins := p.code[m.pc]
		m.pc++
		if err := m.tick(); err != nil {
			return nil, sourceError(p.source, ins.pos, err)
		}
		if err := m.execute(p, ins); err != nil {
			return nil, sourceError(p.source, ins.pos, err)
		}
	}
	output, err := m.encode(m.pop())
	if err != nil {
		return nil, sourceError(p.source, p.code[len(p.code)-1].pos, err)
	}
	return output, nil
}

func (m *machine) tick() error {
	if err := m.ctx.Err(); err != nil {
		return err
	}
	if m.limits.Steps == 0 {
		return fmt.Errorf("execution step limit exceeded; process fewer items")
	}
	m.limits.Steps--
	return nil
}

func (m *machine) values(count int) error {
	if count > m.limits.Values {
		return fmt.Errorf("value limit exceeded; build smaller collections")
	}
	m.limits.Values -= count
	return nil
}

func (m *machine) bytes(count int) error {
	if count > m.limits.Bytes {
		return fmt.Errorf("byte limit exceeded; return less data")
	}
	m.limits.Bytes -= count
	return nil
}

func (m *machine) push(value any) { m.stack = append(m.stack, value) }

func (m *machine) pop() any {
	last := len(m.stack) - 1
	value := m.stack[last]
	m.stack[last] = nil
	m.stack = m.stack[:last]
	return value
}

func (m *machine) execute(p *Program, ins instruction) error {
	switch ins.op {
	case opConst:
		m.push(p.constants[ins.a])
	case opLoad:
		m.push(m.locals[ins.a])
	case opStore:
		m.locals[ins.a] = m.pop()
	case opClear:
		m.locals[ins.a] = nil
	case opDrop:
		m.pop()
	case opJump:
		m.pc = ins.a
	case opBranch, opAnd, opOr:
		return m.branch(ins)
	case opBuiltin:
		return m.builtin(builtinID(ins.a), ins.b)
	case opIter:
		return m.iterate(ins)
	case opNext:
		return m.next(ins)
	}
	return nil
}

func (m *machine) branch(ins instruction) error {
	value, ok := m.pop().(bool)
	if !ok {
		return fmt.Errorf("condition must be boolean")
	}
	if ins.op == opBranch {
		if !value {
			m.pc = ins.a
		}
		return nil
	}
	if (ins.op == opAnd && !value) || (ins.op == opOr && value) {
		m.push(value)
		m.pc = ins.a
	}
	return nil
}

func (m *machine) iterate(ins instruction) error {
	items, ok := m.pop().([]any)
	if !ok {
		return fmt.Errorf("map/filter input must be an array")
	}
	if err := m.values(len(items)); err != nil {
		return err
	}
	loop := iterator{items: items, out: make([]any, 0, len(items)), slot: ins.a}
	if ins.a < 0 {
		loop.filter, loop.slot = true, -ins.a-1
	}
	if len(items) == 0 {
		m.push(loop.out)
		m.pc = ins.b
		return nil
	}
	m.locals[loop.slot] = items[0]
	m.loops = append(m.loops, loop)
	return nil
}

func (m *machine) next(ins instruction) error {
	loop := &m.loops[len(m.loops)-1]
	value := m.pop()
	if loop.filter {
		keep, ok := value.(bool)
		if !ok {
			return fmt.Errorf("filter predicate must be boolean")
		}
		if keep {
			loop.out = append(loop.out, loop.items[loop.index])
		}
	} else {
		loop.out = append(loop.out, value)
	}
	loop.index++
	if loop.index < len(loop.items) {
		m.locals[loop.slot] = loop.items[loop.index]
		m.pc = ins.a
		return nil
	}
	m.push(loop.out)
	m.locals[loop.slot] = nil
	*loop = iterator{}
	m.loops = m.loops[:len(m.loops)-1]
	return nil
}
