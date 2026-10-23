package client

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
)

func TestSideQuestionUsesItsOwnDeadlineAndDoesNotRetry(t *testing.T) {
	for _, status := range []int{http.StatusOK, http.StatusServiceUnavailable} {
		t.Run(http.StatusText(status), func(t *testing.T) {
			var calls int
			ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				calls++
				var question api.SideQuestionRequest
				if err := json.NewDecoder(r.Body).Decode(&question); err != nil {
					t.Error(err)
				}
				if question.Question != "question" ||
					r.Header.Get("Authorization") != "Bearer "+token {
					t.Error("lost question or authentication")
				}
				time.Sleep(20 * time.Millisecond)
				w.WriteHeader(status)
				_ = json.NewEncoder(w).Encode(api.SideAnswer{Text: "answer"})
			}))
			defer ts.Close()
			c, err := Remote(ts.URL, token, "a")
			if err != nil {
				t.Fatal(err)
			}
			c.http.Timeout = time.Millisecond
			ctx, cancel := context.WithTimeout(t.Context(), time.Second)
			defer cancel()
			answer, err := c.SideQuestion(ctx, event.NewID(), "question")
			if status == http.StatusOK && (err != nil || answer.Text != "answer") ||
				status != http.StatusOK && err == nil {
				t.Fatalf("answer = %+v, %v", answer, err)
			}
			if calls != 1 {
				t.Fatalf("requests = %d, want one", calls)
			}
		})
	}
}

func TestSideQuestionOnAnOlderServerSaysSo(t *testing.T) {
	old := httptest.NewServer(http.NotFoundHandler())
	defer old.Close()
	c, err := Remote(old.URL, "", "test")
	if err != nil {
		t.Fatal(err)
	}
	_, err = c.SideQuestion(t.Context(), event.NewID(), "why?")
	if err == nil || !strings.Contains(err.Error(), "update it to use /btw") {
		t.Fatalf("err = %v", err)
	}
}
