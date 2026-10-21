package session

import (
	"encoding/json"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestReadEventsRecovery(t *testing.T) {
	first := "{\"seq\":1,\"type\":\"settings\",\"settings\":{\"effort\":\"low\"}}\r\n"
	second := "{\"seq\":2,\"type\":\"settings\",\"settings\":{\"effort\":\"high\"}}\n"
	broken := "{broken}\n"
	longBroken := strings.Repeat("x", 9000) + "\n"
	for _, tc := range []struct {
		name string
		data string
		ends []int64
		err  string
	}{
		{name: "empty"},
		{name: "complete", data: first + second, ends: []int64{int64(len(first)), int64(len(first + second))}},
		{name: "valid unterminated tail", data: first + strings.TrimSuffix(second, "\n"), ends: []int64{int64(len(first))}},
		{name: "long unterminated tail", data: first + strings.TrimSuffix(longBroken, "\n"), ends: []int64{int64(len(first))}},
		{name: "malformed final line", data: first + broken, ends: []int64{int64(len(first))}},
		{name: "long malformed final line", data: first + longBroken, ends: []int64{int64(len(first))}},
		{name: "malformed interior line", data: first + broken + second, err: "line 2:"},
		{name: "long malformed interior line", data: first + longBroken + second, err: "line 2:"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			events, ends, err := readEvents(strings.NewReader(tc.data))
			if tc.err != "" {
				if err == nil || !strings.Contains(err.Error(), tc.err) {
					t.Fatalf("error = %v, want %q", err, tc.err)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			if !slices.Equal(ends, tc.ends) || len(events) != len(tc.ends) {
				t.Fatalf("got %d events, ends %v; want ends %v", len(events), ends, tc.ends)
			}
			for i, e := range events {
				if e.Seq != uint64(i+1) || e.Type != event.TypeSettings {
					t.Fatalf("event %d = %+v", i, e)
				}
			}
		})
	}
}

func TestReadEventsBufferBoundaries(t *testing.T) {
	body := `{"type":"settings","settings":{"effort":"high"}}`
	for _, size := range []int{4095, 4096, 4097, 8192, 8193} {
		line := body + strings.Repeat(" ", size-len(body)-1) + "\n"
		data := line + body + "\n" + line
		events, ends, err := readEvents(strings.NewReader(data))
		if err != nil {
			t.Fatal(err)
		}
		want := []int64{int64(size), int64(size + len(body) + 1), int64(len(data))}
		if len(events) != 3 || !slices.Equal(ends, want) {
			t.Fatalf("line size %d: %d events, ends %v; want %v", size, len(events), ends, want)
		}
		for _, e := range events {
			if e.Settings == nil || e.Settings.Effort != "high" {
				t.Fatalf("line size %d: event = %+v", size, e)
			}
		}
	}
}

func TestReadEventsOwnsDecodedData(t *testing.T) {
	var want []event.Event
	// cross buffer boundaries repeatedly, including raw JSON and short
	// lines after long ones, so reused storage cannot hide an alias.
	for i, size := range []int{32, 4095, 4096, 4097, 9000, 9000, 32} {
		text := strings.Repeat(string(rune('a'+i)), size)
		want = append(want, event.Event{
			Seq: uint64(i + 1), Type: event.TypeMessage,
			Message: &event.Message{Message: llm.Message{
				Role: llm.Assistant,
				Text: text,
				ToolCalls: []llm.ToolCall{
					{
						ID:        text[:8],
						Name:      "shell",
						Arguments: json.RawMessage(`{"command":"` + text + `"}`),
					},
				},
			}},
		})
	}
	data := encoded(t, want)
	got, ends, err := readEvents(strings.NewReader(data))
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatal("decoded events changed after reading subsequent lines")
	}
	var offset int64
	for i, line := range strings.SplitAfter(data, "\n")[:len(want)] {
		offset += int64(len(line))
		if ends[i] != offset {
			t.Fatalf("line %d ends at %d, want %d", i+1, ends[i], offset)
		}
	}
}
