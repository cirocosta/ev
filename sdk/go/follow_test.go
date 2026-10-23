package client

import (
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"sync"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
)

func TestFollowResumesCursorWithoutReclaiming(t *testing.T) {
	var mu sync.Mutex
	var requests []string
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		requests = append(requests, r.URL.RawQuery)
		attempt := len(requests)
		mu.Unlock()
		enc := json.NewEncoder(w)
		if attempt == 1 {
			_ = enc.Encode(event.Event{Seq: 1, Type: event.TypeInput})
			_ = enc.Encode(event.Event{Type: event.TypeLive})
			return
		}
		_ = enc.Encode(event.Event{Seq: 2, Type: event.TypeMessage})
	}))
	defer server.Close()
	c, err := Remote(server.URL, "", "reader")
	if err != nil {
		t.Fatal(err)
	}
	stop := errors.New("enough")
	var seqs []uint64
	err = c.Follow(
		t.Context(),
		FollowOptions{Session: "session", Claim: true},
		func(e event.Event) error {
			if e.Seq != 0 {
				seqs = append(seqs, e.Seq)
			}
			if e.Seq == 2 {
				return stop
			}
			return nil
		},
	)
	if !errors.Is(err, stop) {
		t.Fatalf("follow: %v", err)
	}
	mu.Lock()
	defer mu.Unlock()
	if len(requests) != 2 || requests[0] != "after=0&claim=1" || requests[1] != "after=1" {
		t.Fatalf("reconnect requests: %v", requests)
	}
	if len(seqs) != 2 || seqs[0] != 1 || seqs[1] != 2 {
		t.Fatalf("delivered sequence numbers: %v", seqs)
	}
}

func TestRemoteRefusesCredentialRedirects(t *testing.T) {
	reached := false
	target := httptest.NewServer(
		http.HandlerFunc(func(http.ResponseWriter, *http.Request) { reached = true }),
	)
	defer target.Close()
	redirect := httptest.NewServer(http.RedirectHandler(target.URL, http.StatusTemporaryRedirect))
	defer redirect.Close()
	c, err := Remote(redirect.URL, "secret", "reader")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := c.Info(t.Context()); err == nil {
		t.Fatal("accepted redirect")
	}
	if reached {
		t.Fatal("followed credential-bearing redirect")
	}
}
