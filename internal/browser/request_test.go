package browser

import (
	"encoding/json"
	"strings"
	"testing"
	"unicode/utf8"
)

func TestRejectUnsafeAndIrrelevantArguments(t *testing.T) {
	for _, args := range []string{
		`{}`, `null`, `{"action":"eval","text":"alert(1)"}`,
		`{"action":"open","url":"file:///etc/passwd"}`,
		`{"action":"open","url":"javascript:alert(1)"}`,
		`{"action":"open","url":"data:text/html,hi"}`,
		`{"action":"open","url":"localhost:3000"}`,
		`{"action":"open","url":"https:///oops"}`,
		`{"action":"open","url":""}`,
		`{"action":"open","url":"http://localhost","cdp":"9222"}`,
		`{"action":"fill","selector":"@e1"}`,
		`{"action":"fill","selector":"@e1","text":null}`,
		`{"action":"fill","selector":"","text":"ok"}`,
		`{"action":"press","text":""}`,
		`{"action":"wait"}`,
		`{"action":"wait","selector":"#a","text":"a"}`,
		`{"action":"wait","selector":"@e1"}`,
		`{"action":"wait","text":"a","timeout_ms":30001}`,
		`{"action":"wait","text":"a","timeout_ms":-1}`,
		`{"action":"scroll","direction":"diagonal"}`,
		`{"action":"scroll","direction":"down","amount":10001}`,
		`{"action":"viewport","width":20000,"height":800}`,
		`{"action":"viewport","width":1280,"height":0}`,
		`{"action":"tab_close","tab":""}`,
		`{"action":"snapshot","url":"http://localhost"}`,
		`{"action":"screenshot","path":"/tmp/anything"}`,
		`{"action":"screenshot","selector":"body"}`,
		`{"action":"close","snapshot":true}`,
	} {
		t.Run(args, func(t *testing.T) {
			if _, err := Parse(json.RawMessage(args)); err == nil {
				t.Fatal("unsafe or irrelevant arguments accepted")
			}
		})
	}
	if _, err := Parse(json.RawMessage(strings.Repeat(" ", 16<<10+1))); err == nil {
		t.Fatal("oversized input accepted")
	}
}

func TestBrowserEffectsAndObservations(t *testing.T) {
	for name, a := range actions {
		t.Run(name, func(t *testing.T) {
			r := Request{Action: name}
			if (r.Effect() != "") != a.effect || r.observe() != a.observe {
				t.Fatalf("effect=%q observe=%v", r.Effect(), r.observe())
			}
			yes, no := true, false
			r.Snapshot = &yes
			if !r.observe() {
				t.Fatal("explicit snapshot ignored")
			}
			r.Snapshot = &no
			if r.observe() {
				t.Fatal("snapshot opt-out ignored")
			}
		})
	}
	if len(actions) != 21 {
		t.Fatalf("action surface changed: %d", len(actions))
	}
}

func TestBrowserIdleLifecycleHasNoIO(t *testing.T) {
	b := new(Browser)
	if b.gate != nil || b.runtime != nil {
		t.Fatal("browser started eagerly")
	}
	if _, err := b.Run(
		t.Context(),
		"/does/not/exist",
		nil,
		Request{Action: "snapshot"},
	); err == nil ||
		!strings.Contains(err.Error(), "use browser action=open") {
		t.Fatalf("unopened observation: %v", err)
	}
	if b.runtime != nil {
		t.Fatal("observation launched browser")
	}
	if err := b.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err := b.Run(
		t.Context(),
		"/does/not/exist",
		nil,
		Request{Action: "open", URL: "http://localhost"},
	); err == nil {
		t.Fatal("closed owner reopened")
	}
	unused := new(Browser)
	if err := unused.Close(); err != nil {
		t.Fatal(err)
	}
	if unused.gate != nil {
		t.Fatal("closing unused browser allocated gate")
	}
}

func TestBoundedObservation(t *testing.T) {
	text := bounded(strings.Repeat("界", 20000))
	if len(text) > maxObservation || !utf8.ValidString(text) ||
		!strings.Contains(text, "observation truncated") {
		t.Fatalf("bad cap: %d bytes", len(text))
	}
}

func TestRunRejectsInvalidDirectRequestsBeforeIO(t *testing.T) {
	for _, r := range []Request{{Action: "eval"}, {Action: "open", URL: "file:///etc/passwd"}, {Action: "fill", Selector: "#name"}, {Action: "close", URL: "http://localhost"}} {
		b := new(Browser)
		if _, err := b.Run(t.Context(), "/does/not/exist", nil, r); err == nil {
			t.Fatalf("accepted %+v", r)
		}
		if b.gate != nil || b.runtime != nil {
			t.Fatal("invalid request allocated browser resources")
		}
	}
}
