package agent

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
)

func BenchmarkReadScheduling(b *testing.B) {
	b.Run("machines_staggered", func(b *testing.B) {
		benchmarkMachineScheduling(b, []int{40, 30, 20, 10, 40, 30, 20, 10})
	})
	b.Run("machines_prefix_straggler", func(b *testing.B) {
		delays := make([]int, 16)
		for i := range delays {
			delays[i] = 5
		}
		delays[0] = 120
		benchmarkMachineScheduling(b, delays)
	})
	b.Run("files_small_100_lines", func(b *testing.B) {
		benchmarkFileScheduling(b, strings.Repeat("a small UTF-8 line\n", 100))
	})
	b.Run("files_large_2MiB_UTF8", func(b *testing.B) {
		benchmarkFileScheduling(
			b,
			strings.Repeat("UTF-8: \u00e9\u754c\n", (2<<20)/len("UTF-8: \u00e9\u754c\n")),
		)
	})
}

func benchmarkMachineScheduling(b *testing.B, delays []int) {
	l := withFakes(nil, fakeSubagents{machines: func(ctx context.Context) string {
		id := tool.CallFrom(ctx).ID
		index, err := strconv.Atoi(id)
		if err != nil {
			panic(err)
		}
		timer := time.NewTimer(time.Duration(delays[index]) * time.Millisecond)
		defer timer.Stop()
		select {
		case <-timer.C:
		case <-ctx.Done():
		}
		return id
	}})
	cs := make([]llm.ToolCall, len(delays))
	for i := range cs {
		cs[i] = llm.ToolCall{
			ID:        strconv.Itoa(i),
			Name:      tool.MachinesTool,
			Arguments: json.RawMessage(`{}`),
		}
	}
	benchmarkReadVariants(b, l, cs)
}

func benchmarkFileScheduling(b *testing.B, content string) {
	dir := b.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "input.txt"), []byte(content), 0o600); err != nil {
		b.Fatal(err)
	}
	shells := shell.New(nil)
	b.Cleanup(shells.Close)
	l := &Loop{Tools: tool.New(dir, shells, nil)}
	cs := make([]llm.ToolCall, 16)
	for i := range cs {
		cs[i] = llm.ToolCall{
			ID:        strconv.Itoa(i),
			Name:      "read_file",
			Arguments: json.RawMessage(`{"path":"input.txt","line_count":100}`),
		}
	}
	benchmarkReadVariants(b, l, cs)
}

func benchmarkReadVariants(b *testing.B, l *Loop, cs []llm.ToolCall) {
	variants := []struct {
		name string
		run  func(context.Context, Host, *turn, []llm.ToolCall) error
	}{
		{"rolling", l.call},
		{"fixed_wave_4", func(ctx context.Context, h Host, t *turn, calls []llm.ToolCall) error {
			return benchmarkFixedWaves(ctx, l, h, t, calls)
		}},
	}
	for _, variant := range variants {
		b.Run(variant.name, func(b *testing.B) {
			b.ReportAllocs()
			for b.Loop() {
				h := &host{}
				if err := variant.run(b.Context(), h, &turn{}, cs); err != nil {
					b.Fatal(err)
				}
				if len(h.records) != len(cs) {
					b.Fatalf("recorded %d results, want %d", len(h.records), len(cs))
				}
			}
		})
	}
}

// benchmarkFixedWaves preserves the merged fixed-wave read path without
// consulting batchLen, whose meaning changed with the rolling scheduler.
func benchmarkFixedWaves(
	ctx context.Context,
	l *Loop,
	h Host,
	t *turn,
	calls []llm.ToolCall,
) error {
	for len(calls) > 0 {
		n := min(4, len(calls))
		outcomes := l.batch(ctx, h, calls[:n])
		t.count(h, outcomes)
		if err := record(ctx, h, calls[:n], outcomes); err != nil {
			return err
		}
		calls = calls[n:]
	}
	return nil
}
