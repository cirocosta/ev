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
	"regexp"
	stdruntime "runtime"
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
	binary := os.Getenv("EV_BROWSER_TEST_CHROME")
	if binary == "" {
		t.Skip("set EV_BROWSER_TEST_CHROME to an installed Chrome executable for live tests")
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
	return b, append(os.Environ(), "EV_BROWSER_CHROME="+binary), server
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

func TestBrowserLiveMacPrivateHome(t *testing.T) {
	if stdruntime.GOOS != "darwin" {
		t.Skip("macOS keychain isolation")
	}
	b, _, server := liveBrowser(t)
	env := []string{
		"EV_BROWSER_CHROME=" + os.Getenv("EV_BROWSER_TEST_CHROME"),
		"PATH=/usr/bin:/bin",
		"HOME=" + t.TempDir(),
		"TMPDIR=" + t.TempDir(),
	}
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	for _, r := range []Request{
		{Action: "open", URL: server.URL},
		{Action: "click", Selector: "#save"},
		{Action: "reload"},
	} {
		o, err := b.Run(ctx, t.TempDir(), env, r)
		if err != nil {
			t.Fatalf("%s with an empty private HOME: %v", r.Action, err)
		}
		if !strings.Contains(o.Text, "Frontend fixture") {
			t.Fatalf("%s snapshot: %s", r.Action, o.Text)
		}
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
