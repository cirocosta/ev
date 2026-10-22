package mcp

import (
	"bufio"
	"context"
	"crypto/subtle"
	"errors"
	"io"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync/atomic"
	"time"
)

type oauthCallback struct {
	address  string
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
	if c.address != "" {
		return c.address
	}
	return "http://" + c.listener.Addr().String() + "/auth/callback"
}

// fetch waits for the authorization code: from the browser's redirect to
// the loopback listener, or, when paste is set, from the redirected
// address typed into the terminal. The paste path signs in a server on
// another machine, whose loopback the browser cannot reach.
func (c *oauthCallback) fetch(
	ctx context.Context,
	address, state, issuer string,
	paste io.Reader,
	present func(string) error,
) (string, error) {
	u, _ := url.Parse(c.redirect())
	gate := &callbackGate{path: u.Path, state: state, issuer: issuer, result: make(chan string, 1)}
	c.server = &http.Server{
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       5 * time.Second,
		WriteTimeout:      5 * time.Second,
		MaxHeaderBytes:    16 << 10,
		Handler:           gate,
	}
	c.done = make(chan struct{})
	go func() { defer close(c.done); _ = c.server.Serve(c.listener) }()
	if e := present(address); e != nil {
		return "", errors.New("OAuth URL presenter failed")
	}
	if paste != nil {
		go gate.read(paste)
	}
	select {
	case code := <-gate.result:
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

// callbackGate accepts the first valid redirect, from either path.
type callbackGate struct {
	path          string
	state, issuer string
	received      atomic.Bool
	result        chan string
}

func callbackHandler(state, issuer string, result chan string) http.Handler {
	return &callbackGate{state: state, issuer: issuer, result: result}
}

func (g *callbackGate) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	path := g.path
	if path == "" {
		path = "/auth/callback"
	}
	if len(r.RequestURI) > 16<<10 || r.Method != "GET" || r.URL.Path != path {
		http.Error(w, "Invalid callback", http.StatusBadRequest)
		return
	}
	switch g.accept(r.URL.RawQuery) {
	case errCallbackInvalid:
		http.Error(w, "Invalid callback", http.StatusBadRequest)
	case errCallbackTaken:
		http.Error(w, "Callback already received", http.StatusConflict)
	default:
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		_, _ = io.WriteString(w, "ev received the sign-in. You can close this tab.\n")
	}
}

var (
	errCallbackInvalid = errors.New("invalid OAuth callback")
	errCallbackTaken   = errors.New("OAuth callback already received")
)

func (g *callbackGate) accept(rawQuery string) error {
	q, e := url.ParseQuery(rawQuery)
	if e != nil || !validCallback(q, g.state, g.issuer) {
		return errCallbackInvalid
	}
	code := q.Get("code")
	if q.Get("error") != "" {
		code = ""
	}
	if !g.received.CompareAndSwap(false, true) {
		return errCallbackTaken
	}
	g.result <- code
	return nil
}

// read takes pasted redirect addresses, one per line, until one is valid.
// Only the query matters: state still binds it to this sign-in.
func (g *callbackGate) read(r io.Reader) {
	lines := bufio.NewScanner(r)
	lines.Buffer(make([]byte, 0, 4096), 16<<10)
	for lines.Scan() {
		u, e := url.Parse(strings.TrimSpace(lines.Text()))
		if e != nil || u.RawQuery == "" {
			continue
		}
		if g.accept(u.RawQuery) != errCallbackInvalid {
			return
		}
	}
}

func openConfiguredCallback(o *OAuthConfig) (*oauthCallback, error) {
	if e := validateRedirectURI(o); e != nil {
		return nil, e
	}
	if o.RedirectURI == "" {
		return openCallback(o.CallbackPort)
	}
	u, _ := url.Parse(o.RedirectURI)
	host := "127.0.0.1"
	if u.Hostname() == "::1" {
		host = "::1"
	}
	l, e := net.Listen("tcp", net.JoinHostPort(host, u.Port()))
	if e != nil {
		return nil, e
	}
	return &oauthCallback{listener: l, address: o.RedirectURI}, nil
}
