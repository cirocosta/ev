package server

import (
	"encoding/json"
	"net/http"
	"os"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// a create the request did not cause to fail may succeed when tried
// again, so it must not read as invalid: subagent runners give up on
// invalid requests.
func TestCreateFailureCodes(t *testing.T) {
	manager, dir := newManager(t)
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	for _, c := range []struct {
		name, cwd, code string
		status          int
	}{
		{"bad cwd", "relative", CodeInvalid, http.StatusBadRequest},
		{"unwritable log", t.TempDir(), CodeUnavailable, http.StatusServiceUnavailable},
	} {
		if err := os.Chmod(dir, 0o500); err != nil {
			t.Fatal(err)
		}
		w := post(t, h, "/v1/sessions", CreateRequest{
			ID: event.NewID(), Cwd: c.cwd, Permissions: event.FullAccess,
		})
		var body ErrorBody
		if err := json.NewDecoder(w.Body).Decode(&body); err != nil {
			t.Fatal(err)
		}
		if w.Code != c.status || body.Code != c.code {
			t.Errorf("%s: %d %+v", c.name, w.Code, body)
		}
	}
	if err := os.Chmod(dir, 0o700); err != nil {
		t.Fatal(err)
	}
}
