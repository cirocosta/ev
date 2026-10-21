package server_test

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/server"
)

func TestGoClientSetPlanningPayload(t *testing.T) {
	for _, enabled := range []bool{true, false} {
		t.Run(map[bool]string{true: "enable", false: "disable"}[enabled], func(t *testing.T) {
			web := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					if r.Method != http.MethodPost ||
						r.URL.Path != "/v1/sessions/session-id/planning" {
						t.Errorf("request = %s %s", r.Method, r.URL.Path)
					}
					if got := r.Header.Get(server.HeaderClient); got != "controller" {
						t.Errorf("client = %q", got)
					}
					var body map[string]any
					if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
						t.Error(err)
					}
					if got, ok := body["enabled"]; !ok || got != enabled {
						t.Errorf("payload = %#v", body)
					}
					if got, ok := body["client"]; ok && got != "" {
						t.Errorf("payload includes client identity: %#v", body)
					}
					w.Header().Set("Content-Type", "application/json")
					_, _ = w.Write([]byte(`{}`))
				}),
			)
			defer web.Close()
			c, err := client.Remote(web.URL, "", "controller")
			if err != nil {
				t.Fatal(err)
			}
			if err := c.SetPlanning(context.Background(), "session-id", enabled); err != nil {
				t.Fatal(err)
			}
		})
	}
}
