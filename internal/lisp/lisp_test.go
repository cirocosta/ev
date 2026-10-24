package lisp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
	"regexp"
	"strings"
	"sync"
	"testing"
)

func mustCompile(t testing.TB, source string) *Program {
	t.Helper()
	p, err := Compile(source)
	if err != nil {
		t.Fatalf("Compile(%q): %v", source, err)
	}
	return p
}

func assertJSON(t testing.TB, got json.RawMessage, want string) {
	t.Helper()
	var a, b any
	if err := json.Unmarshal(got, &a); err != nil {
		t.Fatalf("invalid output %q: %v", got, err)
	}
	if err := json.Unmarshal([]byte(want), &b); err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(a, b) {
		t.Fatalf("got %s, want %s", got, want)
	}
}

func TestSemantics(t *testing.T) {
	tests := []struct{ name, source, want string }{
		{"null", `null`, `null`},
		{"true", `true`, `true`},
		{"false", `false`, `false`},
		{"number", `-1.25e2`, `-125`},
		{"string", `"héllo\n世界"`, `"héllo\n世界"`},
		{"comments", "; before\n(do ; inside\n 1 2) ; after", `2`},
		{"arithmetic", `(+ (- 10 3) (* 2 (/ 9 3)))`, `13`},
		{
			"comparisons",
			`(list (= null null) (= 1 1) (= "a" "a") (= true false) (= 1 "1") (< 1 2) (> 3 2) (not false))`,
			`[true,true,true,false,false,true,true,true]`,
		},
		{"empty collections", `(list (list) (object))`, `[[],{}]`},
		{"collections", `(list (get (object "x" (list 4 5)) "x") (get (list 6 7) 1))`, `[[4,5],7]`},
		{"length bytes", `(list (len "é🌍") (len (list 1 2)) (len (object "a" 1)))`, `[6,2,1]`},
		{"shadow initializer", `(let x 3 (let x (+ x 1) x))`, `4`},
		{"body sequence", `(let x 3 (+ x 1) (+ x 2))`, `5`},
		{
			"nested map filter",
			`(let x 10 (map x (filter n (list 3 1 4 2) (> n 1)) (map y (list 0 1) (+ x y))))`,
			`[[3,4],[4,5],[2,3]]`,
		},
		{
			"nested same-name slots",
			`(let x 9 (list (map x (list 1 2) (list x (map x (list 3 4) x) x)) x))`,
			`[[[1,[3,4],1],[2,[3,4],2]],9]`,
		},
		{"outer binding restored", `(let x 9 (do (map x (list 1 2) x) x))`, `9`},
		{"empty transforms", `(list (map x (list) x) (filter x (list) true))`, `[[],[]]`},
		{"conditional", `(if false 1 2)`, `2`},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			got, err := mustCompile(t, tt.source).Run(context.Background(), nil, Limits{})
			if err != nil {
				t.Fatal(err)
			}
			assertJSON(t, got, tt.want)
		})
	}
}

func TestCompileRejectsInvalidPrograms(t *testing.T) {
	sources := []string{
		"",
		"; only comment",
		"1 2",
		"(",
		")",
		`"unterminated`,
		"1e999",
		"NaN",
		"unknown",
		"(unknown 1)",
		"(do)",
		"(let x 1)",
		"(let 1 2 3)",
		"(let x x x)",
		"(if true 1)",
		"(if true 1 2 3)",
		"(and true)",
		"(or true false true)",
		"(map x (list))",
		"(filter x (list))",
		"(object \"x\")",
		"(get (list))",
		"(len)",
		"(+ 1)",
		"(- 1 2 3)",
		"(* 1)",
		"(/ 1)",
		"(= 1)",
		"(< 1)",
		"(> 1)",
		"(not true false)",
		"(call \"x\")",
		"(lambda x x)",
		"(emit 1)",
	}
	for _, source := range sources {
		t.Run(source, func(t *testing.T) {
			if _, err := Compile(source); err == nil {
				t.Fatalf("accepted %q", source)
			}
		})
	}
	for name, source := range map[string]string{"source size": strings.Repeat(" ", 64*1024) + "0", "depth": strings.Repeat("(not ", 150) + "true" + strings.Repeat(")", 150), "code size": "(list " + strings.Repeat("0 ", 33000) + ")"} {
		t.Run(name, func(t *testing.T) {
			if _, err := Compile(source); err == nil {
				t.Fatal("accepted oversized program")
			}
		})
	}
}

func TestCompileRejectsInvalidUTF8AndBindings(t *testing.T) {
	for name, source := range map[string]string{
		"invalid UTF8 atom":                string([]byte{0xff}),
		"invalid UTF8 string":              "\"" + string([]byte{0xff}) + "\"",
		"invalid UTF8 comment":             ";" + string([]byte{0xff}) + "\n0",
		"unknown binding":                  "(+ missing 1)",
		"let binding escaped":              "(do (let x 1 x) x)",
		"map binding escaped":              "(do (map x (list 1) x) x)",
		"filter binding escaped":           "(do (filter x (list 1) true) x)",
		"iteration binding in initializer": "(map x x x)",
		"branch binding escaped":           "(if true (let x 1 x) x)",
	} {
		t.Run(name, func(t *testing.T) {
			if _, err := Compile(source); err == nil {
				t.Fatalf("accepted %q", source)
			}
		})
	}
}

func TestEffectsEvaluateLeftToRight(t *testing.T) {
	for _, tt := range []struct {
		name, source, want string
		order              []string
	}{
		{"arguments", `(list (call "first" (object)) (call "second" (object)))`, `[1,2]`, []string{"first", "second"}},
		{"object values", `(object "a" (call "first" (object)) "b" (call "second" (object)))`, `{"a":1,"b":2}`, []string{"first", "second"}},
		{"arithmetic operands", `(- (call "first" (object)) (call "second" (object)))`, `-1`, []string{"first", "second"}},
		{"nested call arguments", `(call (do (call "name" (object)) "outer") (object "value" (call "argument" (object))))`, `3`, []string{"name", "argument", "outer"}},
		{"map elements", `(map x (list "first" "second") (call x (object)))`, `[1,2]`, []string{"first", "second"}},
		{"filter elements", `(filter x (list "first" "second") (> (call x (object)) 0))`, `["first","second"]`, []string{"first", "second"}},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var order []string
			host := func(_ context.Context, name string, args json.RawMessage) (json.RawMessage, error) {
				order = append(order, name)
				if name == "outer" {
					assertJSON(t, args, `{"value":2}`)
				}
				return json.RawMessage(fmt.Sprint(len(order))), nil
			}
			got, err := mustCompile(t, tt.source).Run(context.Background(), host, Limits{})
			if err != nil {
				t.Fatal(err)
			}
			assertJSON(t, got, tt.want)
			if !reflect.DeepEqual(order, tt.order) {
				t.Fatalf("call order = %v, want %v", order, tt.order)
			}
		})
	}
}

func TestRuntimeRejectsInvalidValues(t *testing.T) {
	sources := []string{
		`(if 1 2 3)`,
		`(and true 1)`,
		`(or false 1)`,
		`(not 0)`,
		`(+ "1" 2)`,
		`(- true 2)`,
		`(* null 2)`,
		`(/ 1 0)`,
		`(* 1e308 1e308)`,
		`(= (list) (list))`,
		`(= (object) null)`,
		`(< "a" "b")`,
		`(> true false)`,
		`(object "a" 1 "a" 2)`,
		`(object 1 2)`,
		`(get (object) "missing")`,
		`(get (list 1) -1)`,
		`(get (list 1) 1)`,
		`(get (list 1) 0.5)`,
		`(get (list 1) "0")`,
		`(get 1 "x")`,
		`(len 1)`,
		`(map x 1 x)`,
		`(filter x (list 1) x)`,
		`(call 1 (object))`,
		`(call "x" (list))`,
		`(call "x" (object))`,
	}
	location := regexp.MustCompile(`\d+:\d+`)
	for _, source := range sources {
		t.Run(source, func(t *testing.T) {
			_, err := mustCompile(t, "\n"+source).Run(context.Background(), nil, Limits{})
			if err == nil {
				t.Fatal("expected error")
			}
			if !location.MatchString(err.Error()) {
				t.Fatalf("missing line:column: %v", err)
			}
		})
	}
}

func TestSkippedBranchesDoNotCall(t *testing.T) {
	host := func(context.Context, string, json.RawMessage) (json.RawMessage, error) {
		t.Error("unexpected call")
		return nil, errors.New("unexpected")
	}
	for _, source := range []string{`(if true 7 (call "x" (object)))`, `(if false (call "x" (object)) 7)`, `(and false (call "x" (object)))`, `(or true (call "x" (object)))`} {
		if _, err := mustCompile(t, source).Run(context.Background(), host, Limits{}); err != nil {
			t.Fatal(err)
		}
	}
}

func TestCallsAndArrayEvaluation(t *testing.T) {
	calls := 0
	host := func(_ context.Context, name string, args json.RawMessage) (json.RawMessage, error) {
		calls++
		if name != "rows" {
			t.Errorf("tool = %q", name)
		}
		assertJSON(t, args, `{"limit":2}`)
		return json.RawMessage(`[2,1]`), nil
	}
	got, err := mustCompile(
		t,
		`(map x (call "rows" (object "limit" 2)) (+ x 1))`,
	).Run(context.Background(), host, Limits{})
	if err != nil {
		t.Fatal(err)
	}
	assertJSON(t, got, `[3,2]`)
	if calls != 1 {
		t.Fatalf("calls = %d", calls)
	}
	order := []string{}
	serial := func(_ context.Context, name string, _ json.RawMessage) (json.RawMessage, error) {
		order = append(order, name)
		return json.RawMessage(`true`), nil
	}
	_, err = mustCompile(
		t,
		`(do (call "first" (object)) (call "second" (object)))`,
	).Run(context.Background(), serial, Limits{})
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(order, []string{"first", "second"}) {
		t.Fatal(order)
	}
}

func TestHostErrorsAndCancellation(t *testing.T) {
	sentinel := errors.New("host failure")
	calls := 0
	host := func(context.Context, string, json.RawMessage) (json.RawMessage, error) { calls++; return nil, sentinel }
	p := mustCompile(t, `(do (call "x" (object)) (call "y" (object)))`)
	if _, err := p.Run(context.Background(), host, Limits{}); !errors.Is(err, sentinel) {
		t.Fatalf("host cause lost: %v", err)
	}
	if calls != 1 {
		t.Fatalf("failed call retried or execution continued: %d", calls)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := p.Run(ctx, host, Limits{}); !errors.Is(err, context.Canceled) {
		t.Fatalf("cancellation lost: %v", err)
	}
	if calls != 1 {
		t.Fatal("called host with canceled context")
	}
	ctx, cancel = context.WithCancel(context.Background())
	defer cancel()
	host = func(context.Context, string, json.RawMessage) (json.RawMessage, error) {
		cancel()
		return json.RawMessage(`1`), nil
	}
	if _, err := p.Run(ctx, host, Limits{}); !errors.Is(err, context.Canceled) {
		t.Fatalf("callback cancellation lost: %v", err)
	}
}

func TestLimits(t *testing.T) {
	tests := []struct {
		name, source string
		limits       Limits
	}{
		{"steps", `(+ (+ 1 2) (+ 3 4))`, Limits{Steps: 1}},
		{"values", `(list 1 2 3 4)`, Limits{Values: 2}},
		{"bytes", `"abcdefghij"`, Limits{Bytes: 4}},
		{"calls", `(do (call "x" (object)) (call "x" (object)))`, Limits{Calls: 1}},
		{"negative steps", `0`, Limits{Steps: -1}},
		{"negative values", `0`, Limits{Values: -1}},
		{"negative bytes", `0`, Limits{Bytes: -1}},
		{"negative calls", `0`, Limits{Calls: -1}},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			calls := 0
			host := func(context.Context, string, json.RawMessage) (json.RawMessage, error) {
				calls++
				return json.RawMessage(`0`), nil
			}
			if _, err := mustCompile(
				t,
				tt.source,
			).Run(context.Background(), host, tt.limits); err == nil {
				t.Fatal("expected limit error")
			}
			if tt.name == "calls" && calls != 1 {
				t.Fatalf("host calls = %d", calls)
			}
		})
	}
}

func TestUntrustedHostResponses(t *testing.T) {
	tests := []struct {
		name, response string
		limits         Limits
	}{
		{"invalid UTF8", "\"" + string([]byte{0xff}) + "\"", Limits{}},
		{"invalid JSON", `{`, Limits{}},
		{"trailing JSON", `1 2`, Limits{}},
		{"nonfinite", `1e999`, Limits{}},
		{"oversized raw response", strings.Repeat(" ", 256) + `0`, Limits{Bytes: 128}},
		{"decoded nodes", `[0,0,0,0,0,0,0,0]`, Limits{Values: 4}},
		{"decoded depth", strings.Repeat("[", 150) + `0` + strings.Repeat("]", 150), Limits{}},
		{"cumulative bytes", `"abcdefghij"`, Limits{Bytes: 32}},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			host := func(context.Context, string, json.RawMessage) (json.RawMessage, error) {
				return json.RawMessage(tt.response), nil
			}
			if _, err := mustCompile(
				t,
				`(do (call "x" (object)) (call "x" (object)) (call "x" (object)))`,
			).Run(context.Background(), host, tt.limits); err == nil {
				t.Fatal("accepted response beyond limits")
			}
		})
	}
}

func TestProgramReusableConcurrently(t *testing.T) {
	p := mustCompile(t, `(map x (list 1 2 3) (+ x 1))`)
	var wg sync.WaitGroup
	for range 16 {
		wg.Go(func() {
			for range 10 {
				got, err := p.Run(context.Background(), nil, Limits{})
				if err != nil {
					t.Error(err)
					return
				}
				assertJSON(t, got, `[2,3,4]`)
				for i := range got {
					got[i] = 'x'
				}
			}
		})
	}
	wg.Wait()
	got, err := p.Run(context.Background(), nil, Limits{})
	if err != nil {
		t.Fatal(err)
	}
	assertJSON(t, got, `[2,3,4]`)
}

func FuzzCompile(f *testing.F) {
	for _, source := range []string{`null`, `(+ 1 2)`, `(map x (list 1 2) x)`, `(call "x" (object))`, `(let x 1 (if true x 0))`, `"é"`, `(; comment\n)`} {
		f.Add(source)
	}
	f.Fuzz(func(t *testing.T, source string) {
		if len(source) > 2048 {
			t.Skip()
		}
		p, err := Compile(source)
		if err != nil {
			return
		}
		ctx, cancel := context.WithCancel(context.Background())
		defer cancel()
		_, _ = p.Run(ctx, nil, Limits{Steps: 128, Values: 128, Bytes: 1024, Calls: 1})
	})
}

func TestTransformMatchesGo(t *testing.T) {
	for _, size := range []int{10, 1000} {
		t.Run(fmt.Sprint(size), func(t *testing.T) {
			raw := transformFixture(t, size)
			want, err := directTransform(raw)
			if err != nil {
				t.Fatal(err)
			}
			got, err := mustCompile(
				t,
				transformSource,
			).Run(context.Background(), fixtureHost(raw), Limits{})
			if err != nil {
				t.Fatal(err)
			}
			assertJSON(t, got, string(want))
		})
	}
}
