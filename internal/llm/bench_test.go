package llm

import (
	"encoding/json"
	"strings"
	"testing"
)

type quiet struct{}

func (quiet) Text(string) {}
func (quiet) Thinking()   {}

// BenchmarkArguments streams the 100 KB arguments of one call in deltas
// of 4 bytes, as a model writing a file does.
func BenchmarkArguments(b *testing.B) {
	added := []byte(`{"type":"response.output_item.added","output_index":0,` +
		`"item":{"type":"function_call","call_id":"c1","name":"write_file","arguments":""}}`)
	delta, err := json.Marshal(responseEvent{
		Type: "response.function_call_arguments.delta", Delta: strings.Repeat("x", 4),
	})
	if err != nil {
		b.Fatal(err)
	}
	b.ReportAllocs()
	for b.Loop() {
		s := codexStream{stream: quiet{}, items: make(map[int]responseItem)}
		if _, err := s.consume(added); err != nil {
			b.Fatal(err)
		}
		for range 25000 {
			if _, err := s.consume(delta); err != nil {
				b.Fatal(err)
			}
		}
	}
}
