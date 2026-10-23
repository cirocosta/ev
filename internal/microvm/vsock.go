package microvm

import (
	"context"
	"errors"
	"fmt"
	"net"
	"path/filepath"
	"strconv"
	"strings"
	"time"
)

// Dial connects to a guest vsock port through this runtime's private endpoint.
// It bounds connection setup to two seconds. After success, the caller owns
// the connection and its deadlines; canceling ctx no longer closes it.
// Guest readiness and protocol authentication remain the caller's job.
// Firecracker treats host write EOF as full shutdown. Use framed protocols,
// such as HTTP, rather than half-close to delimit requests.
func (r *Runtime) Dial(ctx context.Context, port uint32) (net.Conn, error) {
	select {
	case <-r.done:
		return nil, errors.New("microVM has exited; inspect its state before connecting")
	default:
	}
	conn, err := dialVsock(ctx, filepath.Join(r.dir, "vsock"), port)
	if err != nil {
		return nil, err
	}
	return conn, nil
}

func dialVsock(ctx context.Context, path string, port uint32) (*net.UnixConn, error) {
	if port == 0 || port == ^uint32(0) {
		return nil, errors.New("microVM vsock port must be between 1 and 4294967294")
	}
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	dialer := &net.Dialer{}
	conn, err := dialer.DialContext(ctx, "unix", path)
	if err != nil {
		return nil, err
	}
	unixConn := conn.(*net.UnixConn)
	if err := connectVsock(ctx, unixConn, port); err != nil {
		_ = unixConn.Close()
		return nil, fmt.Errorf("connect to guest vsock port %d: %w", port, err)
	}
	return unixConn, nil
}

func connectVsock(ctx context.Context, conn *net.UnixConn, port uint32) error {
	// cancellation owns the connection only until the handshake completes.
	done := make(chan struct{})
	stop := context.AfterFunc(ctx, func() { _ = conn.Close(); close(done) })
	err := exchangeVsock(conn, port)
	if !stop() {
		<-done
	}
	return errors.Join(err, ctx.Err())
}

func exchangeVsock(conn *net.UnixConn, port uint32) error {
	if _, err := fmt.Fprintf(conn, "CONNECT %d\n", port); err != nil {
		return err
	}
	// read only the short acknowledgement, without swallowing guest bytes
	// sent in the same packet.
	var response [14]byte
	for i := range response {
		if _, err := conn.Read(response[i : i+1]); err != nil {
			return err
		}
		if response[i] == '\n' {
			return checkVsockResponse(string(response[:i]))
		}
	}
	return errors.New("the Firecracker vsock acknowledgement is too long")
}

func checkVsockResponse(line string) error {
	// the acknowledgement names the assigned host port, not the guest port.
	text := strings.TrimPrefix(line, "OK ")
	port, err := strconv.ParseUint(text, 10, 32)
	if !strings.HasPrefix(line, "OK ") || err != nil || strconv.FormatUint(port, 10) != text ||
		port == 0 || port == uint64(^uint32(0)) {
		return errors.New("invalid Firecracker vsock acknowledgement")
	}
	return nil
}
