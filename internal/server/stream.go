package server

import (
	"context"
	"encoding/json"
	"net/http"
	"time"
)

// ndjson writes a stream of JSON values, one per line, each with a write
// deadline so that a client that stops reading cannot hold the stream
// forever.
type ndjson struct {
	encoder    *json.Encoder
	controller *http.ResponseController
}

func newNDJSON(w http.ResponseWriter) *ndjson {
	w.Header().Set("Content-Type", "application/x-ndjson")
	w.Header().Set("Cache-Control", "no-store")
	return &ndjson{encoder: json.NewEncoder(w), controller: http.NewResponseController(w)}
}

func (w *ndjson) send(v any) error {
	_ = w.controller.SetWriteDeadline(time.Now().Add(writeDeadline))
	if err := w.encoder.Encode(v); err != nil {
		return err
	}
	return w.controller.Flush()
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
