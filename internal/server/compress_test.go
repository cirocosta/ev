package server

import (
	"bufio"
	"compress/gzip"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// fetch asks srv for path with Accept-Encoding accept and answers the
// response with its body read raw.
func fetch(t *testing.T, srv *httptest.Server, path, accept string) (*http.Response, []byte) {
	t.Helper()
	req, err := http.NewRequest(http.MethodGet, srv.URL+path, nil)
	if err != nil {
		t.Fatal(err)
	}
	if accept != "" {
		req.Header.Set("Accept-Encoding", accept)
	}
	client := &http.Client{Transport: &http.Transport{DisableCompression: true}}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = resp.Body.Close() }()
	body, err := io.ReadAll(resp.Body)
	if err != nil {
		t.Fatal(err)
	}
	return resp, body
}

func gunzip(t *testing.T, body []byte) string {
	t.Helper()
	r, err := gzip.NewReader(strings.NewReader(string(body)))
	if err != nil {
		t.Fatal(err)
	}
	out, err := io.ReadAll(r)
	if err != nil {
		t.Fatal(err)
	}
	return string(out)
}

func TestGzipsLargeJSONForClientsThatAcceptIt(t *testing.T) {
	large := `{"x":"` + strings.Repeat("a", 4*compressAbove) + `"}` + "\n"
	srv := httptest.NewServer(
		gzipped(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			switch r.URL.Path {
			case "/large":
				reply(w, map[string]string{"x": strings.Repeat("a", 4*compressAbove)})
			case "/small":
				reply(w, map[string]string{"x": "a"})
			case "/refused":
				fail(w, http.StatusConflict, CodeInvalid, io.EOF)
			case "/blob":
				w.Header().Set("Content-Type", "image/png")
				_, _ = w.Write([]byte(strings.Repeat("p", 4*compressAbove)))
			}
		})),
	)
	defer srv.Close()

	resp, body := fetch(t, srv, "/large", "gzip")
	if resp.Header.Get("Content-Encoding") != "gzip" || gunzip(t, body) != large {
		t.Fatalf("large = %q, %d bytes", resp.Header.Get("Content-Encoding"), len(body))
	}
	for _, c := range []struct{ path, accept string }{
		{"/large", ""},
		{"/large", "gzip;q=0"},
		{"/large", "br"},
		{"/small", "gzip"},
		{"/refused", "gzip"},
		{"/blob", "gzip"},
	} {
		resp, _ := fetch(t, srv, c.path, c.accept)
		if got := resp.Header.Get("Content-Encoding"); got != "" {
			t.Errorf("%s with %q: Content-Encoding %q", c.path, c.accept, got)
		}
	}
	if resp, _ := fetch(t, srv, "/refused", "gzip"); resp.StatusCode != http.StatusConflict {
		t.Errorf("refused = %d", resp.StatusCode)
	}
}

// TestGzippedStreamsDeliverEachFrame checks that each live frame
// reaches a client that decodes gzip while the stream stays open, and
// that the body still ends as valid gzip.
func TestGzippedStreamsDeliverEachFrame(t *testing.T) {
	next := make(chan struct{})
	srv := httptest.NewServer(
		gzipped(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			out := newNDJSON(w)
			for range 20 {
				_ = out.encoder.Encode(map[string]string{"text": strings.Repeat("r", 200)})
			}
			_ = out.send(map[string]string{"type": "live"})
			for _, delta := range []string{"one", "two", strings.Repeat("x", 70000)} {
				_ = out.send(map[string]string{"type": "text", "delta": delta})
				select {
				case <-next:
				case <-r.Context().Done():
					return
				}
			}
		})),
	)
	defer srv.Close()

	resp, err := http.Get(srv.URL)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = resp.Body.Close() }()
	if !resp.Uncompressed {
		t.Fatal("the stream was not gzipped")
	}
	lines := make(chan string)
	failed := make(chan error, 1)
	go func() {
		scanner := bufio.NewScanner(resp.Body)
		scanner.Buffer(nil, 1<<20)
		for scanner.Scan() {
			lines <- scanner.Text()
		}
		failed <- scanner.Err()
		close(lines)
	}()
	for _, want := range []string{`"one"`, `"two"`, `"xxxx`} {
		if err := frame(lines, want); err != nil {
			t.Fatal(err)
		}
		next <- struct{}{}
	}
	for range lines {
	}
	if err := <-failed; err != nil {
		t.Fatalf("the body did not end as valid gzip: %v", err)
	}
}

// frame waits for the line that holds want.
func frame(lines <-chan string, want string) error {
	timeout := time.After(5 * time.Second)
	for {
		select {
		case line := <-lines:
			if strings.Contains(line, want) {
				return nil
			}
		case <-timeout:
			return fmt.Errorf("the frame %s did not arrive while the stream was open", want)
		}
	}
}

// TestOnlyRemoteHandlersGzip lists the same sessions on the local
// socket's handler and on a TCP one.
func TestOnlyRemoteHandlersGzip(t *testing.T) {
	manager, _ := newManager(t)
	config := Config{
		Sessions: manager,
		Dir:      t.TempDir(),
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
	}
	local := Handler(config, true, "")
	for i := range 20 {
		id := fmt.Sprintf("%032x", i+1)
		if w := post(t, local, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
			t.Fatalf("create = %d %s", w.Code, w.Body)
		}
	}
	for _, c := range []struct {
		trusted bool
		want    string
	}{{true, ""}, {false, "gzip"}} {
		r := httptest.NewRequest(http.MethodGet, "/v1/sessions", nil)
		r.Header.Set(HeaderClient, "test")
		r.Header.Set("Authorization", "Bearer token")
		r.Header.Set("Accept-Encoding", "gzip")
		w := httptest.NewRecorder()
		Handler(config, c.trusted, "token").ServeHTTP(w, r)
		if w.Code != http.StatusOK || w.Header().Get("Content-Encoding") != c.want {
			t.Errorf(
				"trusted %v: %d, Content-Encoding %q",
				c.trusted,
				w.Code,
				w.Header().Get("Content-Encoding"),
			)
		}
	}
}
