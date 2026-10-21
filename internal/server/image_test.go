package server

import (
	"bytes"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"testing"
)

func TestImageHTTPRoutes(t *testing.T) {
	h, s, location := skillFileHTTP(t)
	data := []byte("\x89PNG\r\n\x1a\n\xff\x00\xfe")
	for _, root := range []string{s.Info().Cwd, filepath.Dir(location)} {
		if err := os.WriteFile(filepath.Join(root, "a ?#.png"), data, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	outside := filepath.Join(t.TempDir(), "outside.png")
	if err := os.WriteFile(outside, data, 0o600); err != nil {
		t.Fatal(err)
	}
	for _, root := range []string{s.Info().Cwd, filepath.Dir(location)} {
		if err := os.Link(outside, filepath.Join(root, "hardlink.png")); err != nil {
			t.Fatal(err)
		}
	}
	base := "/v1/sessions/" + s.Info().ID
	for _, route := range []string{base + "/image?path=", base + "/skill/image?skill=" + url.QueryEscape(location) + "&path="} {
		t.Run(route, func(t *testing.T) {
			response := get(h, route+url.QueryEscape("a ?#.png"), "watcher")
			if response.Code != http.StatusOK || !bytes.Equal(response.Body.Bytes(), data) {
				t.Fatalf("binary: %d %q", response.Code, response.Body)
			}
			for key, want := range map[string]string{"Content-Type": "image/png", "X-Content-Type-Options": "nosniff", "Cache-Control": "no-store"} {
				if got := response.Header().Get(key); got != want {
					t.Fatalf("%s: %q", key, got)
				}
			}
			for _, path := range []string{"missing", "../a ?#.png", "https://example.com/a.png", "hardlink.png"} {
				if response := get(
					h,
					route+url.QueryEscape(path),
					"watcher",
				); response.Code == http.StatusOK {
					t.Fatalf("accepted %s", path)
				}
			}
		})
	}
	for _, scope := range []string{"", filepath.Dir(location), location + "/../SKILL.md"} {
		if response := get(
			h,
			base+"/skill/image?skill="+url.QueryEscape(scope)+"&path="+url.QueryEscape("a ?#.png"),
			"watcher",
		); response.Code == http.StatusOK {
			t.Fatalf("accepted scope %q", scope)
		}
	}
	if response := post(t, h, base+"/image", nil); response.Code != http.StatusMethodNotAllowed {
		t.Fatalf("write route: %d", response.Code)
	}
}
