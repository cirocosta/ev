package browser

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"image/png"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"regexp"
	"slices"
	"strings"
	"testing"
	"time"
)

const fixturePage = `<!doctype html><title>ev browser fixture</title>
<main><h1>Frontend fixture</h1><label>Name <input id="name"></label>
<label>Color <select id="color"><option value="red">Red</option><option value="blue">Blue</option></select></label>
<button id="save" onclick="document.querySelector('#result').textContent='Hello '+document.querySelector('#name').value+' '+document.querySelector('#color').value;localStorage.setItem('saved','yes');document.cookie='saved=yes;path=/';console.error('fixture diagnostic')">Save</button>
<p id="result">Not saved</p><p id="storage"></p></main>
<script>document.querySelector('#storage').textContent=localStorage.getItem('saved')||'fresh';</script>`

func liveBrowser(t *testing.T) (*Browser, []string, *httptest.Server) {
	t.Helper()
	binary := os.Getenv("EV_BROWSER_TEST_BIN")
	if binary == "" {
		t.Skip("set EV_BROWSER_TEST_BIN to the pinned native executable for live browser tests")
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_, _ = fmt.Fprint(w, fixturePage)
	}))
	t.Cleanup(server.Close)
	b := new(Browser)
	t.Cleanup(func() {
		if err := b.Close(); err != nil {
			t.Error(err)
		}
	})
	return b, append(os.Environ(), "EV_BROWSER_BIN="+binary), server
}

func liveAction(t *testing.T, b *Browser, env []string, args string) Observation {
	t.Helper()
	r, err := Parse(json.RawMessage(args))
	if err != nil {
		t.Fatal(err)
	}
	o, err := b.Run(t.Context(), t.TempDir(), env, r)
	if err != nil {
		t.Fatal(err)
	}
	return o
}

func TestBrowserLiveWorkflow(t *testing.T) {
	b, env, server := liveBrowser(t)
	start := time.Now()
	page := liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q}`, server.URL))
	t.Logf("cold open plus snapshot: %s; %d text bytes", time.Since(start), len(page.Text))
	if !strings.Contains(page.Text, "Frontend fixture") {
		t.Fatalf("snapshot=%s", page.Text)
	}
	ref := regexp.MustCompile(`textbox "Name" \[ref=(e\d+)\]`).FindStringSubmatch(page.Text)
	if len(ref) != 2 {
		t.Fatalf("textbox ref missing: %s", page.Text)
	}
	liveAction(t, b, env, fmt.Sprintf(`{"action":"fill","selector":"@%s","text":"Ada"}`, ref[1]))
	liveAction(t, b, env, `{"action":"select","selector":"#color","text":"blue"}`)
	saved := liveAction(t, b, env, `{"action":"click","selector":"#save"}`)
	if !strings.Contains(saved.Text, "Hello Ada blue") {
		t.Fatalf("click snapshot=%s", saved.Text)
	}
	liveAction(t, b, env, `{"action":"wait","text":"Hello Ada blue","timeout_ms":2000}`)
	if read := liveAction(
		t,
		b,
		env,
		`{"action":"read","selector":"#result"}`,
	); !strings.Contains(
		read.Text,
		"Hello Ada blue",
	) {
		t.Fatal(read.Text)
	}
	if logs := liveAction(
		t,
		b,
		env,
		`{"action":"console"}`,
	); !strings.Contains(
		logs.Text,
		"fixture diagnostic",
	) {
		t.Fatal(logs.Text)
	}
	liveAction(t, b, env, `{"action":"viewport","width":390,"height":844}`)
	capture := liveAction(t, b, env, `{"action":"screenshot"}`)
	image, err := png.DecodeConfig(bytes.NewReader(capture.Image))
	if err != nil {
		t.Fatal(err)
	}
	if image.Width != 390 || image.Height != 844 {
		t.Fatalf("viewport screenshot: %dx%d", image.Width, image.Height)
	}
	t.Logf("viewport screenshot: %dx%d, %d bytes", image.Width, image.Height, len(capture.Image))
	if _, err := os.Stat(b.runtime.dir + "/capture.png"); !os.IsNotExist(err) {
		t.Fatalf("capture file retained: %v", err)
	}
	liveAction(t, b, env, `{"action":"reload"}`)
	if storage := liveAction(
		t,
		b,
		env,
		`{"action":"read","selector":"#storage"}`,
	); !strings.Contains(
		storage.Text,
		"yes",
	) {
		t.Fatalf("state not retained: %s", storage.Text)
	}
	other := new(Browser)
	defer func() {
		if err := other.Close(); err != nil {
			t.Error(err)
		}
	}()
	otherPage := liveAction(t, other, env, fmt.Sprintf(`{"action":"open","url":%q}`, server.URL))
	if !strings.Contains(otherPage.Text, "fresh") {
		t.Fatalf("profiles not isolated: %s", otherPage.Text)
	}
	first := liveTabIDs(t, b, env)
	liveAction(t, b, env, fmt.Sprintf(`{"action":"tab_new","url":%q}`, server.URL+"/second"))
	second := liveTabIDs(t, b, env)
	if len(first) != 1 || len(second) != 2 {
		t.Fatalf("tab creation: %v then %v", first, second)
	}
	liveAction(t, b, env, fmt.Sprintf(`{"action":"tab_switch","tab":%q}`, first[0]))
	for _, id := range second {
		if id != first[0] {
			liveAction(t, b, env, fmt.Sprintf(`{"action":"tab_close","tab":%q}`, id))
		}
	}
	dir := b.runtime.dir
	liveAction(t, b, env, `{"action":"close"}`)
	if _, err := os.Stat(dir); !os.IsNotExist(err) {
		t.Fatalf("private profile retained: %v", err)
	}
	fresh := liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q}`, server.URL))
	if !strings.Contains(fresh.Text, "fresh") {
		t.Fatalf("close did not reset state: %s", fresh.Text)
	}
}

func liveTabIDs(t *testing.T, b *Browser, env []string) []string {
	t.Helper()
	var data struct {
		Tabs []struct {
			TabID string `json:"tabId"`
		} `json:"tabs"`
	}
	o := liveAction(t, b, env, `{"action":"tabs"}`)
	if err := json.Unmarshal([]byte(o.Text), &data); err != nil {
		t.Fatal(err)
	}
	var ids []string
	for _, tab := range data.Tabs {
		ids = append(ids, tab.TabID)
	}
	return ids
}

func TestBrowserLiveTransportPerformance(t *testing.T) {
	if testing.Short() {
		t.Skip("transport measurements are opt-in, non-short checks")
	}
	b, env, server := liveBrowser(t)
	liveAction(t, b, env, fmt.Sprintf(`{"action":"open","url":%q,"snapshot":false}`, server.URL))
	// the CLI may restart a daemon when its launch settings differ. measure
	// an independent warm browser, never let it take over ev's owned daemon.
	cliDir, err := os.MkdirTemp("/tmp", "ev-cli-perf-")
	if err != nil {
		t.Fatal(err)
	}
	cliEnv := runtimeEnv(env, cliDir)
	cliEnv = slices.DeleteFunc(
		cliEnv,
		func(s string) bool { return strings.HasPrefix(s, "AGENT_BROWSER_DAEMON=") },
	)
	binary := os.Getenv("EV_BROWSER_TEST_BIN")
	workdir := t.TempDir()
	runCLI := func(ctx context.Context, args ...string) ([]byte, error) {
		cmd := exec.CommandContext(ctx, binary, args...)
		cmd.Env, cmd.Dir = cliEnv, workdir
		return cmd.CombinedOutput()
	}
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		if out, err := runCLI(ctx, "--json", "close"); err != nil {
			t.Errorf("close independent CLI browser: %v: %s (retained %s)", err, out, cliDir)
			return
		}
		// close acknowledges browser cleanup before the daemon's final exit.
		deadline := time.Now().Add(2 * time.Second)
		for time.Now().Before(deadline) {
			if _, err := os.Stat(cliDir + "/browser.pid"); os.IsNotExist(err) {
				if err := os.RemoveAll(cliDir); err != nil {
					t.Error(err)
				}
				return
			}
			time.Sleep(20 * time.Millisecond)
		}
		t.Errorf("CLI daemon did not exit; retained %s", cliDir)
	})
	ctx, cancel := context.WithTimeout(t.Context(), 20*time.Second)
	out, err := runCLI(ctx, "--json", "open", server.URL)
	cancel()
	if err != nil {
		t.Fatalf("warm independent CLI: %v: %s", err, out)
	}
	for _, work := range []struct {
		name    string
		command map[string]any
		args    []string
	}{
		{"read", map[string]any{"action": "gettext", "selector": "#result"}, []string{"--json", "get", "text", "#result"}},
		{"snapshot", Request{Action: "snapshot"}.command(), []string{"--json", "snapshot", "-d", "8"}},
	} {
		t.Run(work.name, func(t *testing.T) {
			var direct, cli []time.Duration
			for range 30 {
				start := time.Now()
				if _, err := b.runtime.request(t.Context(), work.command); err != nil {
					t.Fatal(err)
				}
				direct = append(direct, time.Since(start))
				ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
				start = time.Now()
				out, err := runCLI(ctx, work.args...)
				cancel()
				if err != nil {
					t.Fatalf("CLI: %v: %s", err, out)
				}
				cli = append(cli, time.Since(start))
			}
			slices.Sort(direct)
			slices.Sort(cli)
			t.Logf(
				"30 interleaved warm calls, direct p50=%s p95=%s; native CLI p50=%s p95=%s",
				direct[15],
				direct[28],
				cli[15],
				cli[28],
			)
			if direct[28] >= cli[28] {
				t.Fatalf(
					"direct transport did not beat per-action CLI p95; investigate before delivery",
				)
			}
		})
	}
}
