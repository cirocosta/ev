package main

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	client "github.com/cirocosta/ev/sdk/go"
	"github.com/cirocosta/ev/sdk/go/event"
	"github.com/cirocosta/ev/sdk/go/message"
)

func TestExactGrading(t *testing.T) {
	want := map[string]any{"ids": []int{10, 22}}
	tests := []struct {
		name, answer string
		correct      bool
	}{
		{"exact", `{"ids":[10,22]}`, true},
		{"fence", "```json\n{\"ids\":[10,22]}\n```", true},
		{"reordered", `{"ids":[22,10]}`, false},
		{"extra key", `{"ids":[10,22],"extra":0}`, false},
		{"duplicate key", `{"ids":[],"ids":[10,22]}`, false},
		{"trailing object", `{"ids":[10,22]} {}`, false},
		{"prose", `Answer: {"ids":[10,22]}`, false},
		{"fraction", `{"ids":[10,22.1]}`, false},
		{"null", `null`, false},
		{"truncated", `{"ids":[10,22]`, false},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			if got := equalJSON(tc.answer, want); got != tc.correct {
				t.Fatalf("got %v", got)
			}
		})
	}
	if equalJSON(`{"sum":9007199254740993}`, map[string]any{"sum": int64(9007199254740992)}) {
		t.Fatal("rounded integer accepted")
	}
}

func TestFixturesAndMatchedOrder(t *testing.T) {
	for _, task := range tasks {
		t.Run(task.name, func(t *testing.T) {
			a, b := t.TempDir(), t.TempDir()
			want, err := fixture(a, task)
			if err != nil {
				t.Fatal(err)
			}
			other, err := fixture(b, task)
			if err != nil {
				t.Fatal(err)
			}
			data, err := os.ReadFile(filepath.Join(a, "records.json"))
			if err != nil {
				t.Fatal(err)
			}
			data2, err := os.ReadFile(filepath.Join(b, "records.json"))
			if err != nil {
				t.Fatal(err)
			}
			if string(data) != string(data2) || !reflect.DeepEqual(want, other) {
				t.Fatal("fixtures differ across arms")
			}
			var rows [][]int
			if err := json.Unmarshal(data, &rows); err != nil {
				t.Fatal(err)
			}
			ids := []int{}
			sum := 0
			for _, row := range rows {
				if row[1] == 2 && row[2] == 1 && row[3] > 100 {
					ids = append(ids, row[0])
					sum += row[3]
				}
			}
			expected := map[string]any{"count": len(ids), "sum": sum}
			if task.rows == 24 {
				expected = map[string]any{"ids": []int{10}}
			}
			if !reflect.DeepEqual(want, expected) {
				t.Fatalf("fixture grading mismatch: %v != %v", want, expected)
			}
			if len(rows) != task.rows || len(data) > 30000 {
				t.Fatal("fixture size changed")
			}
		})
	}
	cs := cases(2)
	if len(cs) != 12 {
		t.Fatal(len(cs))
	}
	for i := 0; i < len(cs); i += 2 {
		a, b := cs[i], cs[i+1]
		if a.task != b.task || a.trial != b.trial || a.mode == b.mode {
			t.Fatal("unmatched pair")
		}
	}
	if cs[0].mode != "native" || cs[2].mode != "lisp" || cs[4].mode != "lisp" {
		t.Fatal("order not counterbalanced")
	}
}

func toolMessage(parent, name, args string) *event.Message {
	return &event.Message{
		ParentCall: parent,
		Message: message.Message{
			Role:      message.Assistant,
			ToolCalls: []message.ToolCall{{Name: name, Arguments: json.RawMessage(args)}},
		},
	}
}

func TestStructuralCompliance(t *testing.T) {
	for _, tc := range []struct {
		name, parent, tool, args string
		ok                       bool
	}{
		{"outer code", "", "codemode", `{"source":"(len rows)"}`, true},
		{"nested acquisition", "code1", "shell", `{"action":"run","command":"cat records.json"}`, true},
		{"outer native", "", "shell", `{"action":"run","command":"cat records.json"}`, false},
		{"hidden computation", "code1", "shell", `{"action":"run","command":"python3 compute.py"}`, false},
		{"compound command", "code1", "shell", `{"action":"run","command":"cat records.json; echo 1"}`, false},
		{"poll", "code1", "shell", `{"action":"poll","command":"cat records.json"}`, false},
		{"nested read", "code1", "read_file", `{}`, false},
		{"nested code", "code1", "codemode", `{}`, false},
		{"bad JSON", "code1", "shell", `{`, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got := compliantLisp(
				[]event.Event{{Message: toolMessage(tc.parent, tc.tool, tc.args)}},
			); got != tc.ok {
				t.Fatalf("got %v", got)
			}
		})
	}
	r := result{Status: event.Done, Answer: `{"ids":[10]}`, CodemodeCalls: 1}
	grade(&r, map[string]any{"ids": []int{10}}, "lisp")
	if r.Clean || r.Compliant {
		t.Fatal("Lisp without acquisition accepted")
	}
	p := prompt(tasks[1], "lisp")
	if !strings.Contains(p, "(+ (+ (* 200 count200) (* 300 count300)) (* 400 count400))") ||
		strings.Contains(p, "(+ (* 200 count200) (* 300 count300) (* 400 count400))") {
		t.Fatal("invalid binary arithmetic guidance")
	}
	if small := prompt(
		tasks[0],
		"lisp",
	); strings.Contains(small, "Compute sum") ||
		strings.Contains(small, "count200") {
		t.Fatal("ID-only task received irrelevant aggregation guidance")
	}
}

func TestObservationCounters(t *testing.T) {
	var r result
	pending := false
	outer := toolMessage("", "codemode", `{}`)
	outer.Call = &event.ModelCall{
		Retries: 2,
		Usage: message.Usage{
			InputTokens:       100,
			OutputTokens:      30,
			CachedInputTokens: 80,
			ReasoningTokens:   20,
		},
	}
	observe(&r, outer, &pending)
	observe(&r, toolMessage("code1", "shell", `{}`), &pending)
	failure := &event.Message{
		ParentCall: "code1",
		Failed:     true,
		Message:    message.Message{Role: message.Tool},
	}
	observe(&r, failure, &pending)
	failure.ParentCall = ""
	observe(&r, failure, &pending)
	observe(&r, toolMessage("", "codemode", `{}`), &pending)
	observe(&r, toolMessage("code2", "shell", `{}`), &pending)
	observe(
		&r,
		&event.Message{
			ParentCall: "code2",
			Message:    message.Message{Role: message.Assistant, Text: "nested answer"},
		},
		&pending,
	)
	observe(
		&r,
		&event.Message{
			Message: message.Message{Role: message.Assistant, Text: "final"},
			Call:    &event.ModelCall{Usage: message.Usage{InputTokens: 50, OutputTokens: 10}},
		},
		&pending,
	)
	if r.ModelRequests != 4 || r.OuterCalls != 2 || r.NestedCalls != 2 || r.FailedTools != 2 ||
		r.RepairAttempts != 1 ||
		r.Answer != "final" {
		t.Fatalf("bad counters: %+v", r)
	}
	if r.Usage.InputTokens != 150 || r.Usage.OutputTokens != 40 ||
		r.Usage.CachedInputTokens != 80 ||
		r.Usage.ReasoningTokens != 20 {
		t.Fatal(r.Usage)
	}
}

func TestCollectBudget(t *testing.T) {
	var r result
	pending := false
	turn := ""
	e := event.Event{Seq: 1, Message: toolMessage("", "shell", `{}`)}
	if err := collect(&r, &pending, &turn, time.Now(), 1, e); err == nil {
		t.Fatal("budget not enforced")
	}
	if len(r.Events) != 1 || r.OuterCalls != 1 {
		t.Fatal("budget event not retained")
	}
}

func TestSessionLifecycle(t *testing.T) {
	for _, scenario := range []string{"done", "failed", "ambiguous submit", "budget"} {
		t.Run(scenario, func(t *testing.T) {
			var paths []string
			server := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					paths = append(paths, r.Method+" "+r.URL.Path)
					switch {
					case strings.HasSuffix(r.URL.Path, "/input"):
						if scenario == "ambiguous submit" {
							http.Error(w, "secret provider failure", 500)
							return
						}
						_, _ = fmt.Fprint(w, `{}`)
					case strings.HasSuffix(r.URL.Path, "/events"):
						w.Header().Set("Content-Type", "application/x-ndjson")
						_, _ = fmt.Fprintln(
							w,
							`{"seq":1,"type":"turn.start","turn_start":{"id":"turn1"}}`,
						)
						_, _ = fmt.Fprintln(
							w,
							`{"seq":2,"type":"message","message":{"role":"assistant","tool_calls":[{"id":"s1","name":"shell","arguments":{}}]}}`,
						)
						_, _ = fmt.Fprintln(
							w,
							`{"seq":3,"type":"message","message":{"role":"assistant","text":"{\"ids\":[10]}"}}`,
						)
						status := "done"
						if scenario == "failed" {
							status = "failed"
						}
						_, _ = fmt.Fprintf(
							w,
							"{\"seq\":4,\"type\":\"turn.end\",\"turn_end\":{\"id\":\"turn1\",\"status\":%q}}\n",
							status,
						)
					default:
						_, _ = fmt.Fprint(w, `{}`)
					}
				}),
			)
			defer server.Close()
			c, err := client.Remote(server.URL, "", "eval-test")
			if err != nil {
				t.Fatal(err)
			}
			defer c.CloseIdleConnections()
			budget := 24
			if scenario == "budget" {
				budget = 1
			}
			r := evaluate(
				context.Background(),
				c,
				options{timeout: time.Second, maxCalls: budget},
				t.TempDir(),
				tasks[0],
				0,
				"native",
			)
			if scenario == "done" {
				if !r.Clean || r.Error != "" {
					t.Fatalf("not clean: %+v paths=%v", r, paths)
				}
			} else if r.Error == "" || r.Clean {
				t.Fatalf("failure accepted: %+v", r)
			}
			if strings.Contains(r.Error, "secret") {
				t.Fatal("server error leaked")
			}
			if !strings.HasSuffix(paths[len(paths)-1], "/close") {
				t.Fatal(paths)
			}
			if scenario == "budget" && !strings.HasSuffix(paths[len(paths)-2], "/interrupt") {
				t.Fatal(paths)
			}
		})
	}
}

func TestSessionErrorsStopTrialsAndCheckpoint(t *testing.T) {
	for _, failure := range []string{"create", "claim", "submit", "close"} {
		t.Run(failure, func(t *testing.T) {
			creates, submits := 0, 0
			server := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					switch {
					case r.URL.Path == "/v1/sessions":
						creates++
						if failure == "create" {
							http.Error(w, "private failure", 500)
							return
						}
					case strings.HasSuffix(r.URL.Path, "/claim"):
						if failure == "claim" {
							http.Error(w, "private failure", 500)
							return
						}
					case strings.HasSuffix(r.URL.Path, "/input"):
						submits++
						if failure == "submit" {
							http.Error(w, "private failure", 500)
							return
						}
					case strings.HasSuffix(r.URL.Path, "/close"):
						if failure == "close" {
							http.Error(w, "private failure", 500)
							return
						}
					case strings.HasSuffix(r.URL.Path, "/events"):
						_, _ = fmt.Fprintln(
							w,
							`{"seq":1,"type":"turn.end","turn_end":{"id":"turn1","status":"done"}}`,
						)
						return
					}
					_, _ = fmt.Fprint(w, `{}`)
				}),
			)
			defer server.Close()
			c, err := client.Remote(server.URL, "", "eval-test")
			if err != nil {
				t.Fatal(err)
			}
			defer c.CloseIdleConnections()
			f, err := os.OpenFile(
				filepath.Join(t.TempDir(), "report.json"),
				os.O_CREATE|os.O_EXCL|os.O_RDWR,
				0o600,
			)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = f.Close() }()
			rep := report{}
			err = runTasks(
				context.Background(),
				c,
				options{trials: 2, timeout: time.Second, maxCalls: 24},
				t.TempDir(),
				f,
				&rep,
			)
			if err == nil || creates != 1 || submits > 1 || len(rep.Results) != 1 {
				t.Fatalf(
					"continued after error: creates=%d submits=%d results=%d err=%v",
					creates,
					submits,
					len(rep.Results),
					err,
				)
			}
			data, err := os.ReadFile(f.Name())
			if err != nil {
				t.Fatal(err)
			}
			var saved report
			if err := json.Unmarshal(data, &saved); err != nil {
				t.Fatal(err)
			}
			if len(saved.Results) != 1 || saved.Results[0].Error == "" ||
				strings.Contains(string(data), "private failure") {
				t.Fatal("checkpoint missing or leaked server error")
			}
			if failure == "close" && len(saved.Results[0].CleanupErrors) != 1 {
				t.Fatal("cleanup error missing")
			}
		})
	}
}
