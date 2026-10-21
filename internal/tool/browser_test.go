package tool

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/browser"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
)

func TestBrowserToolIsLazyAndUsesEffectApprovals(t *testing.T) {
	s, _ := newSet(t)
	owner := new(browser.Browser)
	t.Cleanup(func() {
		if err := owner.Close(); err != nil {
			t.Error(err)
		}
	})
	for _, tt := range []struct {
		args   string
		effect bool
	}{
		{`{"action":"open","url":"http://localhost:3000"}`, true},
		{`{"action":"fill","selector":"@e1","text":"secret"}`, true},
		{`{"action":"click","selector":"@e2"}`, true},
		{`{"action":"tab_close","tab":"1"}`, true},
		{`{"action":"snapshot"}`, false},
		{`{"action":"wait","text":"done"}`, false},
		{`{"action":"screenshot"}`, false},
		{`{"action":"open","url":"file:///etc/passwd"}`, false},
	} {
		call := llm.ToolCall{Name: "browser", Arguments: json.RawMessage(tt.args)}
		effect := s.Effect(call)
		if (effect != "") != tt.effect {
			t.Fatalf("%s effect=%q", tt.args, effect)
		}
		if strings.Contains(effect, "secret") {
			t.Fatal("field value leaked into approval hint")
		}
	}
	if text, failed := runBrowserTest(
		t,
		s,
		owner,
		`{"action":"snapshot"}`,
	); !failed ||
		!strings.Contains(text, "no browser is open") {
		t.Fatalf("unopened snapshot=%q, %v", text, failed)
	}
	if text, failed := runBrowserTest(
		t,
		s,
		owner,
		`{"action":"close"}`,
	); failed ||
		text != "browser closed" {
		t.Fatalf("unused close=%q, %v", text, failed)
	}
	if text, failed := runBrowserTest(
		t,
		s,
		owner,
		`{"action":"screenshot"}`,
	); !failed ||
		!strings.Contains(text, "blob store") {
		t.Fatalf("screenshot without store=%q, %v", text, failed)
	}
}

func runBrowserTest(t *testing.T, s *Set, owner *browser.Browser, args string) (string, bool) {
	t.Helper()
	ctx := WithCall(context.Background(), Call{Browser: owner})
	result := s.Run(ctx, llm.ToolCall{Name: "browser", Arguments: json.RawMessage(args)})
	return result.Text, result.Failed
}

func TestBrowserScreenshotUsesSessionBlobStore(t *testing.T) {
	called := 0
	call := Call{PutBlob: func(data []byte) (llm.Attachment, error) {
		called++
		if string(data) != "png" {
			t.Fatalf("image=%q", data)
		}
		return llm.Attachment{Ref: "digest", Mime: "image/png", Width: 390, Height: 844}, nil
	}}
	result, err := browserResult(call, browser.Observation{Text: "page", Image: []byte("png")})
	if err != nil || called != 1 || len(result.Attachments) != 1 ||
		result.Attachments[0].Ref != "digest" ||
		result.Attachments[0].Name != "Browser screenshot" {
		t.Fatalf("result=%+v, calls=%d, err=%v", result, called, err)
	}
	if _, err := browserResult(
		Call{
			PutBlob: func([]byte) (llm.Attachment, error) { return llm.Attachment{}, errors.New("disk full") },
		},
		browser.Observation{Image: []byte("png")},
	); err == nil {
		t.Fatal("blob failure hidden")
	}
	if result, err := browserResult(
		Call{},
		browser.Observation{Text: "no image"},
	); err != nil ||
		result.Text != "no image" {
		t.Fatalf("text-only=%+v, %v", result, err)
	}
}

var benchmarkSpecs []llm.ToolSpec

// this benchmark also runs unmodified against the pre-browser implementation.
func BenchmarkNoBrowserToolCatalog(b *testing.B) {
	shells := shell.New(nil)
	defer shells.Close()
	b.ReportAllocs()
	for b.Loop() {
		benchmarkSpecs = New(".", shells, nil).Specs()
	}
}
