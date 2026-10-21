package browser

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os/exec"
	"sync"
	"time"
)

const maxFrame = 2 << 20

type transportError struct{ err error }

func (e transportError) Error() string { return "browser transport: " + e.err.Error() }
func (e transportError) Unwrap() error { return e.err }

type runtime struct {
	cmd        *exec.Cmd
	conn       net.Conn
	reader     *bufio.Reader
	dir        string
	generation uint64
	done       chan struct{}
	waitErr    error
	cleanupMu  sync.Mutex
	cleanupErr error
	closeOnce  sync.Once
	closeErr   error
}

// request is serialized by the owner; no failed write is retried.
func (r *runtime) request(ctx context.Context, command map[string]any) (json.RawMessage, error) {
	if err := ctx.Err(); err != nil {
		return nil, transportError{err}
	}
	r.generation++
	id := fmt.Sprintf("ev-%d", r.generation)
	payload := make(map[string]any, len(command)+1)
	for k, v := range command {
		payload[k] = v
	}
	payload["id"] = id
	wire, err := json.Marshal(payload)
	if err != nil {
		return nil, err
	}
	if len(wire)+1 > maxFrame {
		return nil, errors.New("browser command exceeds 2 MiB")
	}
	cleanup, err := r.requestDeadline(ctx)
	if err != nil {
		return nil, transportError{err}
	}
	defer cleanup()
	if _, err = r.conn.Write(append(wire, '\n')); err != nil {
		return nil, transportError{err}
	}
	frame, err := readFrame(r.reader)
	if err != nil {
		return nil, transportError{err}
	}
	return decodeResponse(frame, id)
}

func decodeResponse(frame []byte, id string) (json.RawMessage, error) {
	var response struct {
		ID      string          `json:"id"`
		Success *bool           `json:"success"`
		Data    json.RawMessage `json:"data"`
		Error   string          `json:"error"`
	}
	if err := json.Unmarshal(frame, &response); err != nil {
		return nil, transportError{err}
	}
	if response.ID != id || response.Success == nil {
		return nil, transportError{errors.New("invalid browser response envelope or request ID")}
	}
	if !*response.Success {
		return nil, fmt.Errorf("browser backend: %s", response.Error)
	}
	return response.Data, nil
}

func readFrame(reader *bufio.Reader) ([]byte, error) {
	var frame []byte
	for {
		part, err := reader.ReadSlice('\n')
		if len(frame)+len(part) > maxFrame {
			return nil, errors.New("browser response exceeds 2 MiB")
		}
		frame = append(frame, part...)
		if err == nil {
			return frame, nil
		}
		if !errors.Is(err, bufio.ErrBufferFull) {
			return nil, err
		}
	}
}

func (r *runtime) requestDeadline(ctx context.Context) (func(), error) {
	deadline := time.Now().Add(35 * time.Second)
	if d, ok := ctx.Deadline(); ok && d.Before(deadline) {
		deadline = d
	}
	if err := r.conn.SetDeadline(deadline); err != nil {
		return nil, err
	}
	finished := make(chan struct{})
	stop := context.AfterFunc(ctx, func() { _ = r.conn.SetDeadline(time.Now()); close(finished) })
	return func() {
		if !stop() {
			<-finished
		}
		_ = r.conn.SetDeadline(time.Time{})
	}, nil
}
