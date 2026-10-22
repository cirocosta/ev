package client

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func TestSideQuestionOverHTTPDoesNotAppendToSource(t *testing.T) {
	s := start(t)
	id := s.create(t)
	if err := s.client.Submit(
		t.Context(),
		id,
		event.Input{ID: event.NewID(), Mode: event.Steer, Text: "main task"},
	); err != nil {
		t.Fatal(err)
	}
	before := collect(
		t,
		s.client,
		FollowOptions{Session: id},
		func(e event.Event) bool { return e.Type == event.TypeTurnEnd },
	)
	answer, err := s.client.SideQuestion(t.Context(), id, "side question")
	if err != nil || !strings.Contains(answer.Text, "side question") {
		t.Fatalf("answer = %+v, %v", answer, err)
	}
	after := collect(
		t,
		s.client,
		FollowOptions{Session: id},
		func(e event.Event) bool { return e.Type == event.TypeLive },
	)
	before = slices.DeleteFunc(before, func(e event.Event) bool { return e.Seq == 0 })
	after = slices.DeleteFunc(after, func(e event.Event) bool { return e.Seq == 0 })
	if !reflect.DeepEqual(before, after) {
		t.Fatal("side question changed source events")
	}
	info, err := s.client.Info(t.Context())
	if err != nil || !slices.Contains(info.Capabilities, "side-questions") {
		t.Fatalf("missing side question capability: %+v %v", info, err)
	}
	if _, err := s.client.SideQuestion(t.Context(), id, ""); !IsCode(err, server.CodeInvalid) {
		t.Fatalf("invalid question: %v", err)
	}
}

func TestSideQuestionUsesItsOwnDeadlineAndDoesNotRetry(t *testing.T) {
	for _, status := range []int{http.StatusOK, http.StatusServiceUnavailable} {
		t.Run(http.StatusText(status), func(t *testing.T) {
			var calls int
			ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				calls++
				var question server.SideQuestionRequest
				if err := json.NewDecoder(r.Body).Decode(&question); err != nil {
					t.Error(err)
				}
				if question.Question != "question" ||
					r.Header.Get("Authorization") != "Bearer "+token {
					t.Error("lost question or authentication")
				}
				time.Sleep(20 * time.Millisecond)
				w.WriteHeader(status)
				_ = json.NewEncoder(w).Encode(session.SideAnswer{Text: "answer"})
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
