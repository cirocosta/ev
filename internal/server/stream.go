package server

import (
	"bufio"
	"context"
	"encoding/json"
	"net/http"
	"time"
)

// replayBuffer is how much of a run of values, such as a replay, the
// stream gathers before it writes to the client: a long log goes out
// in few large writes rather than many small ones.
const replayBuffer = 64 << 10

// ndjson writes a stream of JSON values, one per line, each write with
// a deadline so that a client that stops reading cannot hold the stream
// forever.
type ndjson struct {
	encoder    *json.Encoder
	buf        *bufio.Writer
	controller *http.ResponseController
}

func newNDJSON(w http.ResponseWriter) *ndjson {
	w.Header().Set("Content-Type", "application/x-ndjson")
	w.Header().Set("Cache-Control", "no-store")
	controller := http.NewResponseController(w)
	buf := bufio.NewWriterSize(deadlined{w, controller}, replayBuffer)
	return &ndjson{encoder: json.NewEncoder(buf), buf: buf, controller: controller}
}

// send writes v and flushes it to the client.
func (w *ndjson) send(v any) error {
	if err := w.write(v); err != nil {
		return err
	}
	if err := w.buf.Flush(); err != nil {
		return err
	}
	return w.controller.Flush()
}

// write writes v without flushing, for a run of values such as a
// replay, which the next send flushes.
func (w *ndjson) write(v any) error {
	return w.encoder.Encode(v)
}

// deadlined sets the write deadline before each write to the client.
type deadlined struct {
	w          http.ResponseWriter
	controller *http.ResponseController
}

func (d deadlined) Write(p []byte) (int, error) {
	_ = d.controller.SetWriteDeadline(time.Now().Add(writeDeadline))
	return d.w.Write(p)
}

// follow writes each value of c, and ping's value when nothing happened
// for keepAlive, until c closes, ctx ends, or a write fails.
func follow[T any](ctx context.Context, w *ndjson, c <-chan T, ping func() T) {
	ticker := time.NewTicker(keepAlive)
	defer ticker.Stop()
	for {
		var v T
		select {
		case next, ok := <-c:
			if !ok {
				return
			}
			v = next
		case <-ticker.C:
			v = ping()
		case <-ctx.Done():
			return
		}
		if w.send(v) != nil {
			return
		}
	}
}
