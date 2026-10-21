package llm

import (
	"context"
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestCodexSingleAttemptRefreshesOwnedTokenOn401(t *testing.T) {
	fresh := jwt(t, time.Now().Add(time.Hour), "acct-new")
	var calls, refreshes int
	codex := newCodex(t, ownedHome(t, "old"), "", fakeOpenAI{
		token: func(w http.ResponseWriter, _ *http.Request) {
			refreshes++
			_ = json.NewEncoder(w).Encode(map[string]any{
				"access_token": fresh, "refresh_token": "refresh-2", "expires_in": 3600,
			})
		},
		responses: func(w http.ResponseWriter, r *http.Request) {
			calls++
			if r.Header.Get("Authorization") != "Bearer "+fresh {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			writeSSE(w, sse(completed))
		},
	})
	request := Request{SingleAttempt: true}
	_, err := codex.Complete(context.Background(), request, nil)
	if calls != 1 || refreshes != 1 || err == nil || !Transient(err) {
		t.Fatalf(
			"first attempt: calls=%d refreshes=%d error=%v transient=%v",
			calls, refreshes, err, Transient(err),
		)
	}
	if _, err := codex.Complete(context.Background(), request, nil); err != nil {
		t.Fatal(err)
	}
	if calls != 2 || refreshes != 1 {
		t.Fatalf("second attempt: calls=%d refreshes=%d", calls, refreshes)
	}
}

func TestCodexSingleAttemptRejectedCredentials(t *testing.T) {
	for _, external := range []bool{false, true} {
		name := "owned"
		if external {
			name = "external"
		}
		t.Run(name, func(t *testing.T) {
			home, codexHome := ownedHome(t, "old"), ""
			action := "delete "
			if external {
				home, codexHome = privateDir(t), privateDir(t)
				access := jwt(t, time.Now().Add(time.Hour), "acct")
				data := []byte(`{"tokens":{"access_token":"` + access + `"}}`)
				if err := os.WriteFile(
					filepath.Join(codexHome, "auth.json"),
					data,
					0o600,
				); err != nil {
					t.Fatal(err)
				}
				action = "run codex login"
			}
			var calls, refreshes int
			codex := newCodex(t, home, codexHome, fakeOpenAI{
				token:     func(w http.ResponseWriter, _ *http.Request) { refreshes++; w.WriteHeader(http.StatusUnauthorized) },
				responses: func(w http.ResponseWriter, _ *http.Request) { calls++; w.WriteHeader(http.StatusUnauthorized) },
			})
			_, err := codex.Complete(context.Background(), Request{SingleAttempt: true}, nil)
			if err == nil || Transient(err) || !strings.Contains(err.Error(), action) {
				t.Fatalf(
					"error=%v transient=%v; want permanent actionable failure",
					err,
					Transient(err),
				)
			}
			wantRefreshes := 1
			if external {
				wantRefreshes = 0
			}
			if calls != 1 || refreshes != wantRefreshes {
				t.Fatalf("calls=%d refreshes=%d", calls, refreshes)
			}
		})
	}
}
