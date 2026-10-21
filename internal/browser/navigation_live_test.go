package browser

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestBrowserLiveNavigation(t *testing.T) {
	b, env, _ := liveBrowser(t)
	var submissions atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		switch q.URL.Path {
		case "/done":
			submissions.Add(1)
			time.Sleep(150 * time.Millisecond)
			_, _ = fmt.Fprint(
				w,
				`<title>Done</title><h1>Submission completed</h1><a href="/">Return</a>`,
			)
		case "/changing":
			_, _ = fmt.Fprint(
				w,
				`<input id="changing" onchange="location.href='/done'"><select id="choosing" onchange="location.href='/done'"><option>a</option><option>b</option></select>`,
			)
		case "/redirect":
			http.Redirect(w, q, "/done", http.StatusFound)
		default:
			_, _ = fmt.Fprint(
				w,
				`<title>Navigation</title><form action="/done"><label>Name <input name="name" id="name"></label><button id="submit">Send</button></form><a id="hash" href="#section">Hash</a><a id="redirect" href="/redirect">Redirect</a><button id="alert" onclick="alert('hello');document.querySelector('#result').textContent='alert dismissed'">Alert</button><button id="confirm" onclick="document.querySelector('#result').textContent=confirm('sure?')?'accepted':'dismissed'">Confirm</button><p id="result">Initial</p><div id="scroll" style="height:50px;overflow:auto"><p style="height:500px">Scrollable</p></div>`,
			)
		}
	}))
	defer server.Close()
	open := func() Observation {
		return liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q}`, server.URL))
	}
	for _, action := range []string{`{"action":"click","selector":"#submit"}`, `{"action":"press","text":"Enter"}`, `{"action":"click","selector":"#redirect"}`} {
		open()
		liveAction(t, b, env, `{"action":"click","selector":"#name","snapshot":false}`)
		done := liveAction(t, b, env, action)
		if !strings.Contains(done.Text, "Submission completed") ||
			strings.Contains(done.Text, "Action completed, but") {
			t.Fatalf("%s: %s", action, done.Text)
		}
	}
	if submissions.Load() != 3 {
		t.Fatalf("submissions=%d; want3 without retries", submissions.Load())
	}
	back := liveAction(t, b, env, `{"action":"back"}`)
	if !strings.Contains(back.Text, "Navigation") {
		t.Fatal(back.Text)
	}
	forward := liveAction(t, b, env, `{"action":"forward"}`)
	if !strings.Contains(forward.Text, "Submission completed") {
		t.Fatal(forward.Text)
	}
	for _, action := range []string{`{"action":"fill","selector":"#changing","text":"navigate","snapshot":true}`, `{"action":"select","selector":"#choosing","text":"b","snapshot":true}`} {
		liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q}`, server.URL+"/changing"))
		done := liveAction(t, b, env, action)
		if !strings.Contains(done.Text, "Submission completed") ||
			strings.Contains(done.Text, "Action completed, but") {
			t.Fatalf("%s: %s", action, done.Text)
		}
	}
	initial := open()
	ref := regexp.MustCompile(`textbox "Name" \[ref=(e\d+)\]`).FindStringSubmatch(initial.Text)
	if len(ref) != 2 {
		t.Fatal(initial.Text)
	}
	liveAction(t, b, env, `{"action":"click","selector":"#hash"}`)
	liveAction(
		t,
		b,
		env,
		fmt.Sprintf(`{"action":"fill","selector":"@%s","text":"same document"}`, ref[1]),
	)
	for _, tt := range []struct{ selector, want string }{{"#alert", "alert dismissed"}, {"#confirm", "dismissed"}} {
		result := liveAction(
			t,
			b,
			env,
			fmt.Sprintf(`{"action":"click","selector":%q}`, tt.selector),
		)
		if !strings.Contains(result.Text, tt.want) {
			t.Fatal(result.Text)
		}
	}
	liveAction(
		t,
		b,
		env,
		`{"action":"scroll","selector":"#scroll","direction":"down","amount":100}`,
	)
	var scroll int
	if err := b.runtime.evaluate(
		t.Context(),
		b.runtime.active,
		`function(){return document.querySelector('#scroll').scrollTop}`,
		nil,
		&scroll,
	); err != nil ||
		scroll == 0 {
		t.Fatalf("scroll=%d: %v", scroll, err)
	}
	scoped := liveAction(t, b, env, `{"action":"snapshot","selector":"form","interactive":true}`)
	if !strings.Contains(scoped.Text, "textbox") || strings.Contains(scoped.Text, "Confirm") {
		t.Fatal(scoped.Text)
	}
	liveAction(t, b, env, `{"action":"errors"}`)
	if err := b.runtime.evaluate(
		t.Context(),
		b.runtime.active,
		`function(){window.onbeforeunload=function(e){e.preventDefault();e.returnValue='stay'};return true}`,
		nil,
		nil,
	); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	result, err := b.Run(ctx, t.TempDir(), env, Request{Action: "open", URL: server.URL + "/done"})
	if err != nil || !strings.Contains(result.Text, "Submission completed") {
		t.Fatalf("beforeunload navigation: %s, %v", result.Text, err)
	}
}

func TestBrowserLiveRefsSurviveOnlyTheirDocumentAndOwner(t *testing.T) {
	b, env, server := liveBrowser(t)
	open := func() string {
		result := liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q}`, server.URL))
		match := regexp.MustCompile(`textbox "Name" \[ref=(e\d+)\]`).FindStringSubmatch(result.Text)
		if len(match) != 2 {
			t.Fatal(result.Text)
		}
		return "@" + match[1]
	}
	reject := func(ref string) {
		text := "wrong"
		if _, err := b.Run(
			t.Context(),
			t.TempDir(),
			env,
			Request{Action: "fill", Selector: ref, Text: &text},
		); err == nil {
			t.Fatalf("accepted stale ref %s", ref)
		}
	}
	old := open()
	// a different tab must not accept the first tab's ref.
	liveAction(t, b, env, fmt.Sprintf(`{"action":"tab_new","url":%q}`, server.URL))
	reject(old)
	liveAction(t, b, env, `{"action":"close"}`)
	fresh := open()
	if fresh == old {
		t.Fatalf("ref reused across explicit close: %s", fresh)
	}
	reject(old)
	// a dead transport creates a new generation, not a replay of the failed action.
	_ = b.runtime.cdp.close()
	if _, err := b.Run(t.Context(), t.TempDir(), env, Request{Action: "read"}); err == nil {
		t.Fatal("dead transport accepted")
	}
	restarted := open()
	if restarted == fresh || restarted == old {
		t.Fatal("ref reused across transport restart")
	}
	reject(fresh)
	liveAction(t, b, env, `{"action":"reload"}`)
	reject(restarted)
	current := open()
	if err := b.runtime.evaluate(
		t.Context(),
		b.runtime.active,
		`function(){document.querySelector('#name').remove();return true}`,
		nil,
		nil,
	); err != nil {
		t.Fatal(err)
	}
	reject(current)
	if _, err := b.Run(
		t.Context(),
		t.TempDir(),
		env,
		Request{Action: "read", Selector: current},
	); err == nil {
		t.Fatal("read accepted a detached snapshot ref")
	}
}

func TestBrowserLiveCloseCancelsAndRemovesProfile(t *testing.T) {
	b, env, server := liveBrowser(t)
	liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q}`, server.URL))
	profile := b.runtime.dir
	done := make(chan error, 1)
	started := make(chan struct{})
	go func() {
		close(started)
		text := "never appears"
		_, err := b.Run(
			context.Background(),
			"",
			env,
			Request{Action: "wait", Text: &text, TimeoutMS: 30000},
		)
		done <- err
	}()
	<-started
	deadline := time.Now().Add(time.Second)
	for {
		b.mu.Lock()
		active := b.cancel != nil
		b.mu.Unlock()
		if active {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("wait did not acquire owner")
		}
		time.Sleep(time.Millisecond)
	}
	if err := b.Close(); err != nil {
		t.Fatal(err)
	}
	select {
	case err := <-done:
		if err == nil {
			t.Fatal("wait unexpectedly matched")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("Close did not cancel waiter")
	}
	if _, err := os.Stat(profile); !os.IsNotExist(err) {
		t.Fatalf("profile not removed: %v", err)
	}
	q := Request{Action: "open", URL: server.URL}
	if _, err := b.Run(t.Context(), t.TempDir(), env, q); err == nil {
		t.Fatal("closed owner reopened")
	}
}

func TestBrowserLiveWaitTimeoutKeepsPage(t *testing.T) {
	b, env, server := liveBrowser(t)
	liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q}`, server.URL))
	_, err := b.Run(
		t.Context(),
		t.TempDir(),
		env,
		Request{Action: "wait", Selector: "#absent", TimeoutMS: 50},
	)
	if err == nil {
		t.Fatal("absent condition matched")
	}
	if b.runtime == nil {
		t.Fatalf("local condition timeout discarded usable page: %v", err)
	}
	liveAction(t, b, env, `{"action":"snapshot"}`)
}

func TestBrowserLiveDownloadsAndPopups(t *testing.T) {
	b, env, _ := liveBrowser(t)
	name := fmt.Sprintf("ev-browser-download-%d.txt", time.Now().UnixNano())
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, q *http.Request) {
		switch q.URL.Path {
		case "/file":
			w.Header().Set("Content-Disposition", "attachment; filename="+name)
			_, _ = fmt.Fprint(w, "data")
		case "/popup":
			_, _ = fmt.Fprint(w, `<title>Popup</title><script>alert('from popup')</script>Popup`)
		default:
			_, _ = fmt.Fprint(
				w,
				`<title>Opener</title><a id="file" href="/file">File</a><button id="popup" onclick="window.open('/popup')">Popup</button><button id="later" onclick="this.textContent='Clicked later'">Later</button>`,
			)
		}
	}))
	t.Cleanup(server.Close)
	liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q,"snapshot":false}`, server.URL))
	liveAction(t, b, env, `{"action":"click","selector":"#file","snapshot":false}`)
	liveAction(t, b, env, `{"action":"click","selector":"#popup","snapshot":false}`)
	// the popup's dialog and its hidden opener must not stall the next click.
	start := time.Now()
	later := liveAction(t, b, env, `{"action":"click","selector":"#later"}`)
	if !strings.Contains(later.Text, "Clicked later") || time.Since(start) > 2*time.Second {
		t.Fatalf("opener stalled behind its popup for %s: %s", time.Since(start), later.Text)
	}
	if tabs := liveAction(t, b, env, `{"action":"tabs"}`); !strings.Contains(tabs.Text, "/popup") {
		t.Fatalf("popup not listed: %s", tabs.Text)
	}
	home, err := os.UserHomeDir()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(home, "Downloads", name)); err == nil {
		_ = os.Remove(filepath.Join(home, "Downloads", name))
		t.Fatal("a page downloaded a file into the user's Downloads folder")
	}
}
