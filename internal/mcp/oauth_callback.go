package mcp

import (
	"context"
	"crypto/subtle"
	"errors"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"sync/atomic"
	"time"
)

type oauthCallback struct {
	listener net.Listener
	server   *http.Server
	done     chan struct{}
}

func openCallback(port int) (*oauthCallback, error) {
	l, e := net.Listen("tcp", net.JoinHostPort("127.0.0.1", strconv.Itoa(port)))
	if e != nil {
		return nil, e
	}
	return &oauthCallback{listener: l}, nil
}

func (c *oauthCallback) redirect() string {
	return "http://" + c.listener.Addr().String() + "/auth/callback"
}

func (c *oauthCallback) fetch(
	ctx context.Context,
	address, state, issuer string,
	present func(string) error,
) (string, error) {
	result := make(chan string, 1)
	c.server = &http.Server{
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       5 * time.Second,
		WriteTimeout:      5 * time.Second,
		MaxHeaderBytes:    16 << 10,
		Handler:           callbackHandler(state, issuer, result),
	}
	c.done = make(chan struct{})
	go func() { defer close(c.done); _ = c.server.Serve(c.listener) }()
	if e := present(address); e != nil {
		return "", errors.New("OAuth URL presenter failed")
	}
	select {
	case code := <-result:
		if code == "" {
			return "", errors.New("OAuth authorization declined")
		}
		return code, nil
	case <-ctx.Done():
		return "", ctx.Err()
	case <-c.done:
		return "", errors.New("OAuth callback closed")
	}
}

func validCallback(q url.Values, state, issuer string) bool {
	if len(q["state"]) != 1 ||
		subtle.ConstantTimeCompare([]byte(q.Get("state")), []byte(state)) != 1 {
		return false
	}
	if len(q["iss"]) > 1 || q.Get("iss") != "" && q.Get("iss") != issuer {
		return false
	}
	if q.Get("error") != "" {
		return len(q["error"]) == 1 && len(q["code"]) == 0
	}
	return len(q["code"]) == 1 && q.Get("code") != "" && len(q.Get("code")) <= 8192
}

func (c *oauthCallback) close() {
	if c.server != nil {
		_ = c.server.Close()
		<-c.done
	} else {
		_ = c.listener.Close()
	}
}

func callbackHandler(state, issuer string, result chan<- string) http.Handler {
	var received atomic.Bool
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if len(r.RequestURI) > 16<<10 || r.Method != "GET" || r.URL.Path != "/auth/callback" {
			http.Error(w, "Invalid callback", http.StatusBadRequest)
			return
		}
		q, e := url.ParseQuery(r.URL.RawQuery)
		if e != nil || !validCallback(q, state, issuer) {
			http.Error(w, "Invalid callback", http.StatusBadRequest)
			return
		}
		code := q.Get("code")
		if q.Get("error") != "" {
			code = ""
		}
		if !received.CompareAndSwap(false, true) {
			http.Error(w, "Callback already received", http.StatusConflict)
			return
		}
		result <- code
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(http.StatusOK)
	})
}
