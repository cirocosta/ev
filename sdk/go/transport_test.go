package client

import (
	"context"
	"net"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
)

func TestStreamFailsWhenHeadersDoNotArrive(t *testing.T) {
	defer func(old time.Duration) { headerTimeout = old }(headerTimeout)
	headerTimeout = 100 * time.Millisecond
	release := make(chan struct{})
	frozen := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {
		<-release
	}))
	defer frozen.Close()
	defer close(release)
	c, err := Remote(frozen.URL, token, "a")
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	o := FollowOptions{Session: event.NewID()}
	err = c.follow(ctx, &o, func(event.Event) error { return nil })
	if err == nil || ctx.Err() != nil {
		t.Fatalf("follow of a frozen server = %v, context %v", err, ctx.Err())
	}
}

func TestSSHMachineEndpoint(t *testing.T) {
	path := filepath.Join(t.TempDir(), "s")
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	remote := &http.Server{
		Handler: http.HandlerFunc(
			func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write([]byte(`{"api":7}`)) },
		),
		ReadHeaderTimeout: time.Second,
	}
	go func() { _ = remote.Serve(listener) }()
	defer func() { _ = remote.Close() }()
	c, err := Machine(api.Machine{Name: "ssh:mini", Unix: path}, "test")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := c.Check(t.Context()); err != nil {
		t.Fatal(err)
	}
	if _, err := Remote("unix://"+path, "", "test"); err == nil {
		t.Fatal("general URL parser accepted Unix")
	}
	for _, m := range []api.Machine{{Name: "mini", Unix: path}, {Name: "ssh:mini", Unix: "relative"}, {Name: "ssh:mini", Unix: path, URL: "http://host"}} {
		if _, err := Machine(m, "test"); err == nil {
			t.Fatalf("accepted %+v", m)
		}
	}
}
