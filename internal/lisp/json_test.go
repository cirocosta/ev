package lisp

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

func jsonMachine() *machine {
	return &machine{
		ctx:    context.Background(),
		limits: Limits{Values: 100000, Bytes: 8 << 20, Steps: 100000},
	}
}

func TestExactJSONNumbers(t *testing.T) {
	for _, text := range []string{"9007199254740993", "9007199254740992", "9.007199254740993e15", "1e308"} {
		t.Run(text, func(t *testing.T) {
			m := jsonMachine()
			v, err := m.decode([]byte(text))
			if err != nil {
				t.Fatal(err)
			}
			got, err := m.encode(v)
			if err != nil {
				t.Fatal(err)
			}
			if string(got) != text {
				t.Fatalf("got %s, want %s", got, text)
			}
		})
	}
	m := jsonMachine()
	a, _ := parseNumber("9007199254740993")
	b, _ := parseNumber("9007199254740992")
	got, err := m.equal(a, b)
	if err != nil || got != false {
		t.Fatalf("adjacent IDs equal: %v %v", got, err)
	}
	c, _ := parseNumber("9.007199254740993e15")
	got, err = m.equal(a, c)
	if err != nil || got != true {
		t.Fatalf("equivalent IDs unequal: %v %v", got, err)
	}
	if _, err := arithmetic(bAdd, a, b); err == nil {
		t.Fatal("large ID arithmetic accepted")
	}
}

func TestExactCompiledNumbers(t *testing.T) {
	for source, want := range map[string]string{
		`9007199254740993`:                          `9007199254740993`,
		`(= 9007199254740993 9007199254740992)`:     `false`,
		`(= 9007199254740993 9.007199254740993e15)`: `true`,
	} {
		got, err := mustCompile(t, source).Run(t.Context(), nil, Limits{})
		if err != nil || string(got) != want {
			t.Fatalf("%s: got %s, want %s (%v)", source, got, want, err)
		}
	}
}

func TestExactHostForwarding(t *testing.T) {
	const want = `{"id":9007199254740993}`
	host := func(_ context.Context, name string, args json.RawMessage) (json.RawMessage, error) {
		if name == "send" && string(args) != want {
			t.Fatalf("forwarded %s", args)
		}
		return json.RawMessage(want), nil
	}
	got, err := mustCompile(
		t,
		`(call "send" (call "receive" (object)))`,
	).Run(context.Background(), host, Limits{})
	if err != nil || string(got) != want {
		t.Fatalf("got %s: %v", got, err)
	}
}

func TestExactEncodingBudgets(t *testing.T) {
	for _, v := range []any{float64(0), float64(1e-9), float64(1e20), "simple", "\x00\b\t\n\f\r\"\\<>&\u2028\u2029é", []any{true, nil}, map[string]any{"key": "value"}} {
		t.Run(fmt.Sprint(v), func(t *testing.T) {
			want, _ := json.Marshal(v)
			m := jsonMachine()
			m.limits.Bytes = len(want)
			got, err := m.encode(v)
			if err != nil || string(got) != string(want) {
				t.Fatalf("exact budget: %s %v", got, err)
			}
			m = jsonMachine()
			m.limits.Bytes = len(want) - 1
			if _, err := m.encode(v); err == nil {
				t.Fatal("accepted insufficient budget")
			}
		})
	}
	got, err := mustCompile(t, "0").Run(context.Background(), nil, Limits{Bytes: 1})
	if err != nil || string(got) != "0" {
		t.Fatalf("tiny literal budget: %s %v", got, err)
	}
	m := jsonMachine()
	raw := []byte(`{"x":0,"long":"` + strings.Repeat("a", 100) + `"}`)
	m.limits.Bytes = len(raw) + 1
	v, err := m.decode(raw)
	if err != nil {
		t.Fatal(err)
	}
	got, err = m.encode(v.(map[string]any)["x"])
	if err != nil || string(got) != "0" {
		t.Fatalf("small extraction: %s %v", got, err)
	}
}

func TestJSONPreflightBounds(t *testing.T) {
	raw := []byte("[" + strings.Repeat("0,", 100000) + "0]")
	allocs := testing.AllocsPerRun(10, func() {
		m := jsonMachine()
		m.limits.Values = 2
		if _, err := m.decode(raw); err == nil {
			t.Fatal("accepted excessive values")
		}
	})
	if allocs > 30 {
		t.Fatalf("preflight allocated tree: %g allocations", allocs)
	}
	m := jsonMachine()
	if _, err := m.decode(
		[]byte(strings.Repeat("[", maxDepth+1) + "0" + strings.Repeat("]", maxDepth+1)),
	); err == nil {
		t.Fatal("accepted excessive depth")
	}
	m = jsonMachine()
	m.limits.Values = 2
	if _, err := m.decode([]byte(`{"key":0}`)); err == nil {
		t.Fatal("object keys not counted")
	}
}

func TestStringEqualityMetered(t *testing.T) {
	m := jsonMachine()
	m.limits.Steps = 2
	text := strings.Repeat("a", 1024)
	if _, err := m.equal(text, text); err == nil {
		t.Fatal("unmetered string equality")
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	m = jsonMachine()
	m.ctx = ctx
	if _, err := m.equal(text, text); err == nil {
		t.Fatal("equality ignored cancellation")
	}
	if _, err := m.decode([]byte(`"` + text + `"`)); err == nil {
		t.Fatal("decode ignored cancellation")
	}
}

func BenchmarkJSONPreflight(b *testing.B) {
	raw := []byte(
		"[" + strings.Repeat(`{"id":123,"name":"example"},`, 999) + `{"id":123,"name":"example"}]`,
	)
	b.Run("Bounded", func(b *testing.B) {
		b.ReportAllocs()
		for b.Loop() {
			m := jsonMachine()
			if _, err := m.decode(raw); err != nil {
				b.Fatal(err)
			}
		}
	})
	b.Run("Standard", func(b *testing.B) {
		b.ReportAllocs()
		for b.Loop() {
			var value any
			if err := json.Unmarshal(raw, &value); err != nil {
				b.Fatal(err)
			}
		}
	})
}

// countingContext makes cancellation during scanning deterministic.
type countingContext struct {
	context.Context
	checks int
}

func (c *countingContext) Err() error {
	c.checks++
	if c.checks >= 4 {
		return context.Canceled
	}
	return nil
}

func TestJSONLongStringCancellation(t *testing.T) {
	m := jsonMachine()
	ctx := &countingContext{Context: context.Background()}
	m.ctx = ctx
	raw := []byte(`"` + strings.Repeat("a", 1<<20) + `"`)
	if _, err := m.decode(raw); err != context.Canceled {
		t.Fatalf("long string scan: %v", err)
	}
	if ctx.checks != 4 {
		t.Fatalf("scan checks: %d", ctx.checks)
	}
}

func TestParseNumber(t *testing.T) {
	for _, text := range []string{"NaN", "Inf", "1e999", "01", "+1", "1.", "true", "null", ""} {
		if _, err := parseNumber(text); err == nil {
			t.Fatalf("accepted %q", text)
		}
	}
	for _, text := range []string{"0", "1.5", "9007199254740991", "-1.25e2"} {
		n, err := parseNumber(text)
		if _, ok := n.(float64); err != nil || !ok {
			t.Fatalf("safe number %q: %T %v", text, n, err)
		}
	}
}
