package browser

import (
	"encoding/json"
	"os"
	"path/filepath"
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

func TestBrowserCommandsAndEffects(t *testing.T) {
	for _, tt := range []struct {
		args    string
		wire    string
		effect  bool
		observe bool
	}{
		{`{"action":"open","url":"http://127.0.0.1:3000/"}`, `{"action":"navigate","url":"http://127.0.0.1:3000/","waitUntil":"domcontentloaded"}`, true, true},
		{`{"action":"fill","selector":"@e1","text":""}`, `{"action":"fill","selector":"@e1","value":""}`, true, false},
		{`{"action":"select","selector":"select","text":"red","snapshot":true}`, `{"action":"select","selector":"select","values":"red"}`, true, true},
		{`{"action":"press","text":"Enter","snapshot":false}`, `{"action":"press","key":"Enter"}`, true, false},
		{`{"action":"snapshot","interactive":true,"selector":"main"}`, `{"action":"snapshot","interactive":true,"compact":false,"maxDepth":8,"selector":"main"}`, false, false},
		{`{"action":"read"}`, `{"action":"gettext","selector":"body"}`, false, false},
		{`{"action":"wait","url":"**/done"}`, `{"action":"wait","url":"**/done","timeout":10000}`, false, false},
		{`{"action":"scroll","direction":"down"}`, `{"action":"scroll","direction":"down","amount":600}`, true, false},
		{`{"action":"tab_switch","tab":"tab1"}`, `{"action":"tab_switch","tabId":"tab1"}`, true, true},
		{`{"action":"tabs"}`, `{"action":"tab_list"}`, false, false},
		{`{"action":"viewport","width":390,"height":844}`, `{"action":"viewport","width":390,"height":844,"deviceScaleFactor":1}`, true, false},
		{`{"action":"console"}`, `{"action":"console"}`, false, false},
		{`{"action":"errors"}`, `{"action":"errors"}`, false, false},
		{`{"action":"close"}`, `{"action":"close"}`, true, false},
	} {
		t.Run(tt.args, func(t *testing.T) {
			r, err := Parse(json.RawMessage(tt.args))
			if err != nil {
				t.Fatal(err)
			}
			data, err := json.Marshal(r.command())
			if err != nil {
				t.Fatal(err)
			}
			var want map[string]any
			if err := json.Unmarshal([]byte(tt.wire), &want); err != nil {
				t.Fatal(err)
			}
			wantData, _ := json.Marshal(want)
			if string(data) != string(wantData) {
				t.Fatalf("command = %s, want %s", data, wantData)
			}
			if (r.Effect() != "") != tt.effect || r.observe() != tt.observe {
				t.Fatalf("effect=%q observe=%v", r.Effect(), r.observe())
			}
		})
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

func TestBoundedObservationAndScreenshotRead(t *testing.T) {
	text := bounded(strings.Repeat("界", 20000))
	if len(text) > maxObservation || !utf8.ValidString(text) ||
		!strings.Contains(text, "observation truncated") {
		t.Fatalf("bad cap: %d bytes", len(text))
	}
	dir := t.TempDir()
	path := filepath.Join(dir, "image.png")
	if err := os.WriteFile(path, []byte("image"), 0o600); err != nil {
		t.Fatal(err)
	}
	if data, err := readImage(path); err != nil || string(data) != "image" {
		t.Fatalf("read: %q %v", data, err)
	}
	link := filepath.Join(dir, "link")
	if err := os.Symlink(path, link); err != nil {
		t.Fatal(err)
	}
	if _, err := readImage(link); err == nil {
		t.Fatal("followed screenshot symlink")
	}
	if _, err := readImage(dir); err == nil {
		t.Fatal("accepted screenshot directory")
	}
	if err := os.WriteFile(path, make([]byte, maxImage+1), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := readImage(path); err == nil {
		t.Fatal("accepted oversized screenshot")
	}
}
