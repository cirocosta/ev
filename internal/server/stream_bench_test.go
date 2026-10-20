package server

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/session"
)

// streamer is a provider whose calls stream their text in pieces: the
// first call reads a file, the second answers.
type streamer struct{ calls int }

func (s *streamer) Model() string { return "streamer" }

func (s *streamer) Complete(
	_ context.Context,
	_ llm.Request,
	stream llm.Stream,
) (llm.Response, error) {
	for range 40 {
		stream.Text("some streamed words. ")
		time.Sleep(time.Millisecond)
	}
	s.calls++
	if s.calls%2 == 1 {
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{
			ID: "c1", Name: "read_file", Arguments: json.RawMessage(`{"path":"notes.txt"}`),
		}}}}, nil
	}
	return llm.Response{Message: llm.Message{
		Role: llm.Assistant, Text: strings.Repeat("some streamed words. ", 40),
	}}, nil
}

// cpu is the CPU time the process used so far.
func cpu() time.Duration {
	var usage syscall.Rusage
	_ = syscall.Getrusage(syscall.RUSAGE_SELF, &usage)
	return time.Duration(usage.Utime.Nano() + usage.Stime.Nano())
}

// BenchmarkStream runs one streaming turn, a tool call between two
// streamed answers, while viewers follow the session's events.
func BenchmarkStream(b *testing.B) {
	for _, viewers := range []int{1, 3} {
		b.Run(fmt.Sprintf("viewers=%d", viewers), func(b *testing.B) { benchStream(b, viewers) })
	}
}

func benchStream(b *testing.B, viewers int) {
	cwd := b.TempDir()
	notes := strings.Repeat("a line of notes to read\n", 200)
	if err := os.WriteFile(filepath.Join(cwd, "notes.txt"), []byte(notes), 0o600); err != nil {
		b.Fatal(err)
	}
	provider := &streamer{}
	manager, err := session.NewManager(session.Deps{
		Dir: filepath.Join(b.TempDir(), "sessions"),
		Runtime: func(event.Settings) (agent.Runtime, error) {
			return agent.Native{Provider: provider, Window: 1 << 20}, nil
		},
	})
	if err != nil {
		b.Fatal(err)
	}
	h := Handler(Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "streamer", Permissions: event.FullAccess},
		Dir:      cwd,
	}, true, "")
	server := httptest.NewServer(h)
	// shutting down ends the streams, which closing the server waits for.
	defer server.Close()
	defer func() { _ = manager.Shutdown() }()
	id := strings.Repeat("b", 32)
	if w := post(b, h, "/v1/sessions", CreateRequest{ID: id, Cwd: cwd}); w.Code != http.StatusOK {
		b.Fatal(w.Code, w.Body)
	}
	ends := make(chan struct{}, 1024)
	for range viewers {
		go watch(b, server.URL+"/v1/sessions/"+id+"/events", ends)
	}
	await := func() {
		for range viewers {
			<-ends
		}
	}
	turn := func() {
		input := event.Input{ID: event.NewID(), Text: "read the notes", Mode: event.Queue}
		if w := post(b, h, "/v1/sessions/"+id+"/input", input); w.Code != http.StatusOK {
			b.Fatal(w.Code, w.Body)
		}
		await()
	}
	// the first turn loads what later turns reuse.
	turn()
	b.ReportAllocs()
	start := cpu()
	n := 0
	for b.Loop() {
		turn()
		n++
	}
	b.ReportMetric(float64((cpu()-start).Microseconds())/float64(n), "cpu-us/op")
}

// watch follows a session's events, noting each turn end on ends.
func watch(b *testing.B, url string, ends chan<- struct{}) {
	request, err := http.NewRequest(http.MethodGet, url, nil)
	if err != nil {
		b.Error(err)
		return
	}
	request.Header.Set(HeaderClient, "bench")
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		b.Error(err)
		return
	}
	defer func() { _ = response.Body.Close() }()
	lines := bufio.NewScanner(response.Body)
	lines.Buffer(nil, 1<<20)
	for lines.Scan() {
		if bytes.Contains(lines.Bytes(), []byte(`"type":"turn.end"`)) {
			ends <- struct{}{}
		}
	}
}
