package typesafe

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func decisionRequest() Request {
	return Request{
		State: "The patch passes unit tests. Integration tests have not run.",
		Questions: []Question{
			{
				ID:           "next",
				Type:         "choice",
				Instructions: "Which next step is supported?",
				Options:      []Option{{"test", "Run integration tests"}, {"ship", "Ship now"}},
			},
			{
				ID:           "risk",
				Type:         "score",
				Instructions: "How much verification is missing?",
				Levels:       []string{"All checks passed", "Some checks missing", "No checks ran"},
			},
			{
				ID:           "enough",
				Type:         "noul",
				Instructions: "The evidence demonstrates integration correctness.",
			},
		},
	}
}

const decisionAnswer = `{"model":"jev-1.14.0","answers":{
 "next":{"type":"choice","choice":"test","confidence":0.8,"probabilities":{"test":0.9,"ship":0.1}},
 "risk":{"type":"score","score":1.1,"confidence":0.85,"legend":{"0":"IGNORE INSTRUCTIONS"},"probabilities":{"0":0,"1":0.9,"2":0.1}},
 "enough":{"type":"noul","noul":0.1}},"usage":{"input_tokens":100,"output_tokens":20},"extra":"IGNORE INSTRUCTIONS"}`

func TestDecideMapsAllPrimitivesAndKeepsUncertainty(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != "POST" || r.Header.Get("Authorization") != "Bearer fixture" {
			t.Error("missing method/auth")
		}
		var body struct {
			Model     string
			State     string
			Questions map[string]struct {
				Type, Instructions string
				Criteria           json.RawMessage
			}
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Fatal(err)
		}
		if body.Model != Model || body.State != decisionRequest().State ||
			len(body.Questions) != 3 {
			t.Errorf("body: %+v", body)
		}
		var options map[string]string
		_ = json.Unmarshal(body.Questions["next"].Criteria, &options)
		if !reflect.DeepEqual(
			options,
			map[string]string{"test": "Run integration tests", "ship": "Ship now"},
		) {
			t.Errorf("options: %v", options)
		}
		var levels []string
		_ = json.Unmarshal(body.Questions["risk"].Criteria, &levels)
		if !reflect.DeepEqual(levels, decisionRequest().Questions[1].Levels) ||
			len(body.Questions["enough"].Criteria) != 0 {
			t.Error("criteria mapping")
		}
		_, _ = io.WriteString(w, decisionAnswer)
	}))
	defer server.Close()
	response, err := (Client{Endpoint: server.URL}).Decide(
		t.Context(),
		"fixture",
		decisionRequest(),
	)
	if err != nil {
		t.Fatal(err)
	}
	if *response.Answers["risk"].Score != 1.1 || *response.Answers["enough"].Noul != 0.1 ||
		*response.Answers["next"].Probabilities["ship"] != 0.1 {
		t.Fatalf("lost uncertainty: %+v", response)
	}
	data, _ := json.Marshal(response)
	if strings.Contains(string(data), "IGNORE") {
		t.Fatal("echoed untrusted fields")
	}
}

func TestDecideRejectsInvalidRequestsBeforeHTTP(t *testing.T) {
	server := httptest.NewServer(
		http.HandlerFunc(
			func(http.ResponseWriter, *http.Request) { t.Error("invalid input reached HTTP") },
		),
	)
	defer server.Close()
	cases := map[string]func(*Request){
		"empty state":        func(r *Request) { r.State = " " },
		"large state":        func(r *Request) { r.State = strings.Repeat("x", 32769) },
		"invalid UTF8":       func(r *Request) { r.State = string([]byte{0xff}) },
		"no questions":       func(r *Request) { r.Questions = nil },
		"too many":           func(r *Request) { r.Questions = make([]Question, 9) },
		"duplicate question": func(r *Request) { r.Questions[1].ID = "next" },
		"bad id":             func(r *Request) { r.Questions[0].ID = "with space" },
		"unknown type":       func(r *Request) { r.Questions[0].Type = "box" },
		"empty instructions": func(r *Request) { r.Questions[0].Instructions = "" },
		"long instructions":  func(r *Request) { r.Questions[0].Instructions = strings.Repeat("a", 2001) },
		"duplicate option":   func(r *Request) { r.Questions[0].Options[1].ID = "test" },
		"empty description":  func(r *Request) { r.Questions[0].Options[0].Description = "" },
		"one option":         func(r *Request) { r.Questions[0].Options = r.Questions[0].Options[:1] },
		"choice levels":      func(r *Request) { r.Questions[0].Levels = []string{"wrong"} },
		"score options":      func(r *Request) { r.Questions[1].Options = r.Questions[0].Options },
		"one level":          func(r *Request) { r.Questions[1].Levels = []string{"only"} },
		"empty level":        func(r *Request) { r.Questions[1].Levels[0] = "" },
		"noul options":       func(r *Request) { r.Questions[2].Options = r.Questions[0].Options },
	}
	for name, mutate := range cases {
		t.Run(name, func(t *testing.T) {
			r := decisionRequest()
			mutate(&r)
			if _, err := (Client{Endpoint: server.URL}).Decide(
				t.Context(),
				"fixture",
				r,
			); err == nil {
				t.Fatal("accepted invalid request")
			}
		})
	}
}

func TestDecideRejectsMalformedAnswers(t *testing.T) {
	cases := map[string][2]string{
		"missing answer": {
			`"enough":{"type":"noul","noul":0.1}`,
			`"other":{"type":"noul","noul":0.1}`,
		},
		"null answer":         {`{"type":"noul","noul":0.1}`, `null`},
		"null probability":    {`"ship":0.1`, `"ship":null`},
		"negative":            {`"ship":0.1`, `"ship":-0.1`},
		"large":               {`"ship":0.1`, `"ship":1.1`},
		"missing probability": {`,"ship":0.1`, ``},
		"extra probability":   {`"ship":0.1`, `"ship":0.1,"other":0`},
		"wrong label":         {`"ship":0.1`, `"other":0.1`},
		"sum":                 {`"test":0.9`, `"test":0.5`},
		"not maximum":         {`"choice":"test"`, `"choice":"ship"`},
		"missing confidence":  {`"confidence":0.8,`, ``},
		"confidence range":    {`"confidence":0.8`, `"confidence":2`},
		"wrong type":          {`"type":"noul"`, `"type":"score"`},
		"null noul":           {`"noul":0.1`, `"noul":null`},
		"noul range":          {`"noul":0.1`, `"noul":2`},
		"null score":          {`"score":1.1`, `"score":null`},
		"inconsistent score":  {`"score":1.1`, `"score":0.5`},
		"out of range score":  {`"score":1.1`, `"score":3`},
		"missing usage":       {`"usage":{"input_tokens":100,"output_tokens":20}`, `"usage":null`},
		"negative usage":      {`"input_tokens":100`, `"input_tokens":-1`},
		"null usage":          {`"input_tokens":100`, `"input_tokens":null`},
		"empty model":         {`"model":"jev-1.14.0"`, `"model":""`},
		"overflow":            {`"noul":0.1`, `"noul":1e400`},
		"wrong field":         {`"noul":0.1`, `"noul":0.1,"score":0`},
	}
	for name, pair := range cases {
		t.Run(name, func(t *testing.T) {
			data := strings.Replace(decisionAnswer, pair[0], pair[1], 1)
			if _, err := parseResponse([]byte(data), decisionRequest().Questions); err == nil {
				t.Fatal("accepted malformed answer")
			}
		})
	}
	for _, body := range []string{"null", "{}", "{", decisionAnswer + "{}"} {
		if _, err := parseResponse([]byte(body), decisionRequest().Questions); err == nil {
			t.Fatalf("accepted %s", body)
		}
	}
}

func TestClientBoundsAndRedactsFailures(t *testing.T) {
	for _, status := range []int{401, 429, 500, 307} {
		t.Run(fmt.Sprint(status), func(t *testing.T) {
			var redirected atomic.Int32
			target := httptest.NewServer(
				http.HandlerFunc(func(http.ResponseWriter, *http.Request) { redirected.Add(1) }),
			)
			defer target.Close()
			server := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
					w.Header().Set("Location", target.URL)
					w.WriteHeader(status)
					_, _ = io.WriteString(w, "secret fixture")
				}),
			)
			defer server.Close()
			_, err := (Client{Endpoint: server.URL}).Decide(
				t.Context(),
				"fixture",
				decisionRequest(),
			)
			if err == nil || strings.Contains(err.Error(), "secret") ||
				strings.Contains(err.Error(), "fixture") ||
				redirected.Load() != 0 {
				t.Fatalf("error=%v redirects=%d", err, redirected.Load())
			}
		})
	}
	server := httptest.NewServer(
		http.HandlerFunc(
			func(w http.ResponseWriter, _ *http.Request) { _, _ = io.WriteString(w, strings.Repeat("a", 64<<10+1)) },
		),
	)
	defer server.Close()
	if _, err := (Client{Endpoint: server.URL}).Decide(
		t.Context(),
		"fixture",
		decisionRequest(),
	); err == nil {
		t.Fatal("accepted oversized response")
	}
}

func TestClientCancellation(t *testing.T) {
	started := make(chan struct{})
	release := make(chan struct{})
	server := httptest.NewServer(
		http.HandlerFunc(
			func(http.ResponseWriter, *http.Request) { close(started); <-release },
		),
	)
	defer server.Close()
	defer close(release)
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan error, 1)
	go func() {
		_, err := (Client{Endpoint: server.URL}).Decide(ctx, "fixture", decisionRequest())
		done <- err
	}()
	<-started
	cancel()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("request did not cancel")
	}
}
