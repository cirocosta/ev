package lisp

import (
	"context"
	"encoding/json"
	"fmt"
	"testing"
)

const (
	arithmeticSource = `(+ (* 12 3) (/ (- 100 4) 2))`
	transformSource  = `(let rows (call "fixture.rows" (object)) (map row (filter row rows (> (get row "score") 90)) (get row "id")))`
)

var (
	benchmarkJSON    json.RawMessage
	benchmarkProgram *Program
)

func fixtureHost(raw json.RawMessage) Host {
	return func(_ context.Context, name string, _ json.RawMessage) (json.RawMessage, error) {
		if name != "fixture.rows" {
			return nil, fmt.Errorf("unexpected fixture tool %q", name)
		}
		return raw, nil
	}
}

func transformFixture(t testing.TB, size int) json.RawMessage {
	t.Helper()
	rows := make([]map[string]any, size)
	for i := range rows {
		rows[i] = map[string]any{"id": i, "score": i % 100, "name": "issue"}
	}
	raw, err := json.Marshal(rows)
	if err != nil {
		t.Fatal(err)
	}
	return raw
}

// decode generic JSON values on both paths, rather than giving Go a typed-decoding advantage.
func directTransform(raw json.RawMessage) (json.RawMessage, error) {
	var rows []any
	if err := json.Unmarshal(raw, &rows); err != nil {
		return nil, err
	}
	ids := make([]any, 0)
	for _, value := range rows {
		row := value.(map[string]any)
		if row["score"].(float64) > 90 {
			ids = append(ids, row["id"])
		}
	}
	return json.Marshal(ids)
}

func BenchmarkCompileArithmetic(b *testing.B) {
	b.ReportAllocs()
	for b.Loop() {
		p, err := Compile(arithmeticSource)
		if err != nil {
			b.Fatal(err)
		}
		benchmarkProgram = p
	}
}

func BenchmarkRunArithmetic(b *testing.B) {
	p := mustCompile(b, arithmeticSource)
	ctx := context.Background()
	b.ReportAllocs()
	for b.Loop() {
		raw, err := p.Run(ctx, nil, Limits{})
		if err != nil {
			b.Fatal(err)
		}
		benchmarkJSON = raw
	}
}

func BenchmarkCompileRunArithmetic(b *testing.B) {
	ctx := context.Background()
	b.ReportAllocs()
	for b.Loop() {
		p, err := Compile(arithmeticSource)
		if err != nil {
			b.Fatal(err)
		}
		raw, err := p.Run(ctx, nil, Limits{})
		if err != nil {
			b.Fatal(err)
		}
		benchmarkJSON = raw
	}
}

func BenchmarkDirectArithmetic(b *testing.B) {
	x, y, z := float64(12), float64(100), float64(4)
	b.ReportAllocs()
	for b.Loop() {
		raw, err := json.Marshal(x*3 + (y-z)/2)
		if err != nil {
			b.Fatal(err)
		}
		benchmarkJSON = raw
	}
}

func BenchmarkTransform(b *testing.B) {
	for _, size := range []int{10, 1000} {
		b.Run(fmt.Sprint(size), func(b *testing.B) {
			raw := transformFixture(b, size)
			host := fixtureHost(raw)
			ctx := context.Background()
			p := mustCompile(b, transformSource)
			b.Run("Go", func(b *testing.B) {
				b.ReportAllocs()
				for b.Loop() {
					result, err := directTransform(raw)
					if err != nil {
						b.Fatal(err)
					}
					benchmarkJSON = result
				}
			})
			b.Run("Lisp", func(b *testing.B) {
				b.ReportAllocs()
				for b.Loop() {
					result, err := p.Run(ctx, host, Limits{})
					if err != nil {
						b.Fatal(err)
					}
					benchmarkJSON = result
				}
			})
			b.Run("LispCompileRun", func(b *testing.B) {
				b.ReportAllocs()
				for b.Loop() {
					program, err := Compile(transformSource)
					if err != nil {
						b.Fatal(err)
					}
					result, err := program.Run(ctx, host, Limits{})
					if err != nil {
						b.Fatal(err)
					}
					benchmarkJSON = result
				}
			})
		})
	}
}
