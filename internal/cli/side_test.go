package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/term"
)

func TestBtwCommandReturnsWithoutBlockingTerminal(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var request server.SideQuestionRequest
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Error(err)
		}
		if request.Question != "what is happening?" ||
			r.URL.Path != "/v1/sessions/"+parentID+"/side-question" {
			t.Errorf("request = %+v, path = %s", request, r.URL.Path)
		}
		close(started)
		<-release
		_ = json.NewEncoder(w).Encode(session.SideAnswer{Text: "answer\x1b[2J"})
	}))
	defer ts.Close()
	c, err := client.Remote(ts.URL, "token", "a")
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	u := &ui{target: target{client: c}, editor: term.NewEditor(&out, 100, 0)}
	s := newAttachment(context.Background(), u, parentID, "")
	s.state.Approval = &event.Approval{ID: "waiting"}
	s.ui.editor.SetDraft("/btw what is happening?")
	s.submit(event.Steer)
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("side question was blocked by the main approval")
	}
	if !strings.Contains(out.String(), "answering side question") {
		t.Error("no pending indication")
	}
	close(release)
	select {
	case then := <-s.results:
		then()
	case <-time.After(time.Second):
		t.Fatal("answer did not reach terminal")
	}
	if !strings.Contains(out.String(), "[btw] answer") ||
		strings.Contains(out.String(), "answer\x1b[2J") {
		t.Fatalf("missing or unsafe side answer: %q", out.String())
	}
}
