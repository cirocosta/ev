package server

import (
	"compress/gzip"
	"encoding/binary"
	"hash/crc32"
	"mime"
	"net/http"
	"strconv"
	"strings"
	"sync"
)

// compressAbove is the size from which an answer goes out gzipped:
// smaller ones fit in a packet or two either way.
const compressAbove = 1400

// gzipped gzips the JSON and NDJSON answers of next for clients that
// accept it. Only the TCP listeners use it: over a tailnet the bytes of
// a large answer cost round trips, which gzip at its fastest level
// saves for a millisecond of CPU per half megabyte; on the local socket
// bytes are nearly free.
func gzipped(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Add("Vary", "Accept-Encoding")
		if !acceptsGzip(r.Header.Get("Accept-Encoding")) {
			next.ServeHTTP(w, r)
			return
		}
		g := &gzipWriter{ResponseWriter: w}
		defer g.close()
		next.ServeHTTP(g, r)
	})
}

// acceptsGzip reports whether an Accept-Encoding value allows gzip.
func acceptsGzip(accept string) bool {
	for part := range strings.SplitSeq(accept, ",") {
		coding, params, _ := strings.Cut(part, ";")
		if strings.EqualFold(strings.TrimSpace(coding), "gzip") {
			return weighted(params)
		}
	}
	return false
}

// weighted reports whether the parameters of a coding leave it
// acceptable: no q, or a q above zero.
func weighted(params string) bool {
	for param := range strings.SplitSeq(params, ";") {
		name, value, _ := strings.Cut(param, "=")
		if strings.EqualFold(strings.TrimSpace(name), "q") {
			q, err := strconv.ParseFloat(strings.TrimSpace(value), 64)
			return err == nil && q > 0
		}
	}
	return true
}

var gzipWriters = sync.Pool{New: func() any {
	w, _ := gzip.NewWriterLevel(nil, gzip.BestSpeed)
	return w
}}

// gzipWriter holds the start of an answer until it knows whether the
// answer is worth gzipping: once it grows past compressAbove, or when
// the handler flushes or returns.
//
// A stream compresses only up to its first flush, which ends a replay.
// Its gzip writer, 800 KB of state, then goes back to the pool, and
// the live frames that follow go out as stored blocks of the same
// gzip body: an open stream holds no compressor.
type gzipWriter struct {
	http.ResponseWriter
	status  int
	pending []byte
	decided bool
	gz      *gzip.Writer
	// stored is set once the body continues in stored blocks.
	stored bool
	// crc and size cover what the body holds so far, for the trailer.
	crc  uint32
	size uint32
}

func (g *gzipWriter) WriteHeader(status int) {
	if g.status == 0 {
		g.status = status
	}
}

func (g *gzipWriter) Write(p []byte) (int, error) {
	if g.status == 0 {
		g.status = http.StatusOK
	}
	if !g.decided {
		if len(g.pending)+len(p) < compressAbove {
			g.pending = append(g.pending, p...)
			return len(p), nil
		}
		if err := g.decide(true); err != nil {
			return 0, err
		}
	}
	return g.write(p)
}

// write sends p in the encoding decided.
func (g *gzipWriter) write(p []byte) (int, error) {
	switch {
	case g.gz != nil:
		g.track(p)
		return g.gz.Write(p)
	case g.stored:
		return g.store(p)
	default:
		return g.ResponseWriter.Write(p)
	}
}

func (g *gzipWriter) track(p []byte) {
	g.crc = crc32.Update(g.crc, crc32.IEEETable, p)
	g.size += uint32(len(p)) // gzip keeps the size modulo 2^32
}

// store writes p as stored deflate blocks, none of them final.
func (g *gzipWriter) store(p []byte) (int, error) {
	written := 0
	for len(p) > 0 {
		n := min(len(p), 0xffff)
		head := []byte{0, byte(n), byte(n >> 8), ^byte(n), ^byte(n >> 8)}
		if _, err := g.ResponseWriter.Write(head); err != nil {
			return written, err
		}
		if _, err := g.ResponseWriter.Write(p[:n]); err != nil {
			return written, err
		}
		g.track(p[:n])
		written += n
		p = p[n:]
	}
	return written, nil
}

// decide sends the head, gzipped when the answer is large and is JSON
// that succeeded, and then what was held back.
func (g *gzipWriter) decide(large bool) error {
	g.decided = true
	status := g.status
	if status == 0 {
		status = http.StatusOK
	}
	h := g.Header()
	if large && status == http.StatusOK && h.Get("Content-Encoding") == "" &&
		compressible(h.Get("Content-Type")) {
		h.Del("Content-Length")
		h.Set("Content-Encoding", "gzip")
		g.gz = gzipWriters.Get().(*gzip.Writer)
		g.gz.Reset(g.ResponseWriter)
	}
	g.ResponseWriter.WriteHeader(status)
	pending := g.pending
	g.pending = nil
	if len(pending) == 0 {
		return nil
	}
	_, err := g.write(pending)
	return err
}

// compressible reports whether a Content-Type names JSON or NDJSON.
func compressible(contentType string) bool {
	kind, _, _ := mime.ParseMediaType(contentType)
	return kind == "application/json" || kind == "application/x-ndjson"
}

// FlushError sends what the handler wrote so far; a stream's live
// frames go out as they come.
func (g *gzipWriter) FlushError() error {
	if !g.decided {
		if err := g.decide(false); err != nil {
			return err
		}
	}
	switch {
	case g.gz != nil:
		// a sync flush ends the compressed blocks on a byte boundary,
		// where stored blocks may follow.
		err := g.gz.Flush()
		g.release()
		g.stored = true
		if err != nil {
			return err
		}
	case g.stored:
		// an empty stored block, as a sync flush ends, makes decoders
		// hand on what came before it.
		if _, err := g.ResponseWriter.Write([]byte{0, 0, 0, 0xff, 0xff}); err != nil {
			return err
		}
	}
	return http.NewResponseController(g.ResponseWriter).Flush()
}

func (g *gzipWriter) Flush() { _ = g.FlushError() }

// Unwrap lets a ResponseController reach the connection, for deadlines.
func (g *gzipWriter) Unwrap() http.ResponseWriter { return g.ResponseWriter }

func (g *gzipWriter) close() {
	if !g.decided {
		_ = g.decide(false)
	}
	switch {
	case g.gz != nil:
		_ = g.gz.Close()
		g.release()
	case g.stored:
		// an empty final stored block, then the gzip trailer.
		end := []byte{1, 0, 0, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0}
		binary.LittleEndian.PutUint32(end[5:], g.crc)
		binary.LittleEndian.PutUint32(end[9:], g.size)
		_, _ = g.ResponseWriter.Write(end)
	}
}

func (g *gzipWriter) release() {
	g.gz.Reset(nil)
	gzipWriters.Put(g.gz)
	g.gz = nil
}
