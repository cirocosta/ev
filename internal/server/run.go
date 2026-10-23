package server

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"os"
	"sync"
	"sync/atomic"
	"time"

	"github.com/cirocosta/ev/internal/fsutil"
	"github.com/cirocosta/ev/internal/routine"
)

// ErrRunning reports that another server holds the state directory.
var ErrRunning = errors.New("an ev server is already running")

const stopTimeout = 10 * time.Second

// Options configure Run.
type Options struct {
	Config
	// Lock is the file whose lock makes this the only server of its state.
	Lock string
	// Socket is the path of the local, trusted socket.
	Socket string
	// Listen is an optional TCP address for clients with the token.
	Listen string
	// Token authenticates clients of Listen, and of the tailnet listener
	// when they come from a device of another owner.
	Token string
	// Ready is called once the listeners accept connections, with the
	// tailnet address, which is empty when there is none.
	Ready func(tailnet string)
	// Routines run in the background while the server does, each with
	// its own budget.
	Background []*routine.Scheduler
	// Report receives errors of background work, such as a failed memory
	// sync with a peer; nil drops them.
	Report func(error)
}

// endpoint serves one listener with one handler.
type endpoint struct {
	listener net.Listener
	handler  http.Handler
}

// Run serves until ctx ends or a trusted client stops the server, then
// stops every session. The local socket serves first; the tailnet listener
// joins once Tailscale answers, which can take seconds on macOS.
func Run(ctx context.Context, o Options) error {
	unlock, err := lock(o.Lock)
	if err != nil {
		return err
	}
	defer unlock()
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	o.Shutdown = cancel
	o.sshOnboarding = newSSHOnboarding(ctx, o.SSHBundleID)
	defer func() { cancel(); o.sshOnboarding.close() }()
	o.learned = new(atomic.Pointer[string])
	workers := &sshWorkers{machines: make(map[string]Machine), report: o.Report}
	o.Workers = workers.snapshot
	var workerWG sync.WaitGroup
	workerWG.Go(func() { workers.run(ctx, o.ProjectSettings) })
	defer func() { cancel(); workerWG.Wait() }()
	endpoints, err := listen(o)
	if err != nil {
		return err
	}
	defer func() { _ = os.Remove(o.Socket) }()
	var (
		wg      sync.WaitGroup
		servers []*http.Server
	)
	serve := func(e endpoint) {
		server := newServer(ctx, e.handler)
		servers = append(servers, server)
		wg.Go(func() { _ = server.Serve(e.listener) })
	}
	for _, e := range endpoints {
		serve(e)
	}
	address := ""
	if o.Tailnet != nil {
		// a machine without Tailscale still serves locally.
		if e, err := listenTailnet(ctx, o); err == nil {
			serve(e)
			address = e.listener.Addr().String()
		}
	}
	if o.Ready != nil {
		o.Ready(address)
	}
	background(ctx, &wg, o)
	wg.Go(func() { syncMemory(ctx, o) })
	<-ctx.Done()
	if o.Voice != nil {
		// voice records its end in its session before sessions stop.
		o.Voice.Close()
	}
	stopCtx, stop := context.WithTimeout(context.Background(), stopTimeout)
	defer stop()
	for _, server := range servers {
		err = errors.Join(err, server.Shutdown(stopCtx))
	}
	wg.Wait()
	return errors.Join(err, o.Sessions.Shutdown())
}

// background runs the routines and the notifications until ctx ends.
func background(ctx context.Context, wg *sync.WaitGroup, o Options) {
	for _, r := range o.Background {
		wg.Go(func() { r.Run(ctx) })
	}
	if o.Notifications != nil {
		wg.Go(func() { o.Notifications.Run(ctx) })
	}
}

// syncMemory pulls the project facts of the tailnet's other servers
// until ctx ends, when the server keeps memory and serves a tailnet.
func syncMemory(ctx context.Context, o Options) {
	if o.Memory == nil || o.Tailnet == nil {
		return
	}
	sync := &memorySync{
		store: o.Memory, peers: newDiscovery(o.Tailnet).list, client: probeClient,
		report: o.Report,
	}
	sync.run(ctx)
}

// newServer serves handler with request contexts derived from ctx, so that
// event streams end when the server stops.
func newServer(ctx context.Context, handler http.Handler) *http.Server {
	return &http.Server{
		Handler:           handler,
		BaseContext:       func(net.Listener) context.Context { return ctx },
		ReadHeaderTimeout: 10 * time.Second,
	}
}

// listen opens the local socket and, when asked for, the token listener.
func listen(o Options) ([]endpoint, error) {
	_ = os.Remove(o.Socket)
	local, err := net.Listen("unix", o.Socket)
	if err != nil {
		return nil, fmt.Errorf("listen on %s: %w", o.Socket, err)
	}
	if err := os.Chmod(o.Socket, 0o600); err != nil {
		_ = local.Close()
		return nil, err
	}
	endpoints := []endpoint{{buffered{local}, Handler(o.Config, true, "")}}
	if o.Listen == "" {
		return endpoints, nil
	}
	remote, err := tokenListener(o)
	if err != nil {
		_ = local.Close()
		return nil, err
	}
	return append(endpoints, endpoint{remote, Handler(o.Config, false, o.Token)}), nil
}

// localBuffer is the send buffer of each local connection. With the
// system's default (8 KiB on macOS), a replay's 64 KiB write waits for
// a client that decodes as it reads, so encoding and decoding take
// turns instead of overlapping.
const localBuffer = 1 << 20

// buffered gives each connection it accepts a larger send buffer.
type buffered struct{ net.Listener }

func (l buffered) Accept() (net.Conn, error) {
	conn, err := l.Listener.Accept()
	if c, ok := conn.(*net.UnixConn); ok {
		_ = c.SetWriteBuffer(localBuffer)
	}
	return conn, err
}

func tokenListener(o Options) (net.Listener, error) {
	if o.Token == "" {
		return nil, errors.New("a TCP listener needs a token")
	}
	return net.Listen("tcp", o.Listen)
}

// lock takes an exclusive lock on path without waiting.
func lock(path string) (func(), error) {
	file, err := fsutil.TryLock(path)
	if errors.Is(err, fsutil.ErrLocked) {
		return nil, ErrRunning
	}
	if err != nil {
		return nil, err
	}
	return func() { _ = file.Close() }, nil
}
