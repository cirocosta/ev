package browser

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"testing"
)

// benchmarkPage matches the eb reference fixture byte for byte so layout, AX
// tree, and screenshot work do not depend on different page contents.
const benchmarkPage = `<!doctype html>
<title>Fixture</title>
<h1>Form</h1>
<form action="/hello">
  <label>Name <input name="name"></label>
  <label>Color <select name="color"><option value="red">Red</option><option value="blue">Blue</option></select></label>
  <button type="submit">Send</button>
</form>
<div id="fancy" onclick="document.getElementById('out').textContent='clicked fancy'" style="cursor:pointer">Fancy</div>
<button id="late" onclick="setTimeout(() => document.body.insertAdjacentHTML('beforeend', '<p id=later>Later</p>'), 200)">Later</button>
<button onclick="alert('hi')">Alert</button>
<p id="out"></p>
<div id="box" style="height:100px;overflow:auto"><div style="height:1000px">tall</div></div>
<script>console.log("fixture ready", {a: 1}); setTimeout(() => { throw new Error("late boom") }, 0)</script>`

// BenchmarkLive includes Parse and the public Run boundary, like the eb
// reference. One browser and page stay warm across all subbenchmarks; startup
// and navigation are outside the timers. Open suppresses its default snapshot;
// read, fill, and screenshot do not request an automatic snapshot by default.
func BenchmarkLive(b *testing.B) {
	chrome := os.Getenv("EV_BROWSER_TEST_CHROME")
	if chrome == "" || testing.Short() {
		b.Skip("set EV_BROWSER_TEST_CHROME to an installed Chrome executable for live benchmarks")
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/" {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("Content-Type", "text/html")
		_, _ = fmt.Fprint(w, benchmarkPage)
	}))
	b.Cleanup(server.Close)
	browser := new(Browser)
	b.Cleanup(func() {
		if err := browser.Close(); err != nil {
			b.Error(err)
		}
	})
	env := append(os.Environ(), "EV_BROWSER_CHROME="+chrome)
	dir := b.TempDir()
	run := func(args string) {
		request, err := Parse([]byte(args))
		if err != nil {
			b.Fatal(err)
		}
		if _, err := browser.Run(context.Background(), dir, env, request); err != nil {
			b.Fatal(err)
		}
	}
	run(`{"action":"open","url":"` + server.URL + `","snapshot":false}`)
	for _, operation := range []struct{ name, args string }{
		{"read", `{"action":"read","selector":"#out"}`},
		{"snapshot", `{"action":"snapshot"}`},
		{"fill", `{"action":"fill","selector":"input[name=name]","text":"Ada"}`},
		{"screenshot", `{"action":"screenshot"}`},
	} {
		b.Run(operation.name, func(b *testing.B) {
			b.ReportAllocs()
			for b.Loop() {
				run(operation.args)
			}
		})
	}
}
