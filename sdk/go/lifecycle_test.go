package client

import (
	"net"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"
)

func TestCloseIdleConnectionsReleasesBothPools(t *testing.T) {
	closed := make(chan net.Conn, 8)
	server := httptest.NewUnstartedServer(
		http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			_, _ = w.Write([]byte(`{}`))
		}),
	)
	server.Config.ConnState = func(conn net.Conn, state http.ConnState) {
		if state == http.StateClosed {
			closed <- conn
		}
	}
	server.Start()
	defer server.Close()
	c, err := Remote(server.URL, "", "client")
	if err != nil {
		t.Fatal(err)
	}
	defer c.CloseIdleConnections()
	for range 2 {
		if _, err := c.Info(t.Context()); err != nil {
			t.Fatal(err)
		}
		if _, err := c.SideQuestion(t.Context(), "session", "question"); err != nil {
			t.Fatal(err)
		}
		c.CloseIdleConnections()
		// each request family owns a pool; closing one must not strand the other.
		for range 2 {
			select {
			case <-closed:
			case <-time.After(5 * time.Second):
				t.Fatal("an idle transport connection was not released")
			}
		}
	}
}
