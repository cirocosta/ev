package lisp

import (
	"context"
	"testing"
)

func TestLetReleasesExpiredLocals(t *testing.T) {
	p := mustCompile(t, `(do (let x (list 1 2 3) (len x)) (let y (list 4 5) y))`)
	limits, err := (Limits{}).defaults()
	if err != nil {
		t.Fatal(err)
	}
	m := machine{ctx: t.Context(), limits: limits, locals: make([]any, p.slots)}
	for m.pc < len(p.code) {
		ins := p.code[m.pc]
		m.pc++
		if err := m.execute(p, ins); err != nil {
			t.Fatal(err)
		}
	}
	for i, value := range m.locals {
		if value != nil {
			t.Errorf("expired slot %d retains %v", i, value)
		}
	}
	// clearing a local must not mutate the collection returned from its body.
	got, err := m.encode(m.pop())
	if err != nil {
		t.Fatal(err)
	}
	assertJSON(t, got, `[4,5]`)
}

func TestUncompiledProgramReturnsError(t *testing.T) {
	for _, p := range []*Program{nil, {}} {
		if _, err := p.Run(context.Background(), nil, Limits{}); err == nil {
			t.Fatal("uncompiled program accepted")
		}
	}
}
