package memory

import (
	"fmt"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func BenchmarkSearchQuery(b *testing.B) {
	facts := make([]event.Fact, 100)
	for i := range facts {
		facts[i] = event.Fact{ID: fmt.Sprint(i), Text: fmt.Sprintf("token%04d detail", i)}
	}
	for _, count := range []int{8, 512} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			var query strings.Builder
			for i := range count {
				fmt.Fprintf(&query, "token%04d ", i)
			}
			text := query.String()
			b.ReportAllocs()
			for b.Loop() {
				if found := Search(facts, text, 10); len(found) == 0 {
					b.Fatal("no matches")
				}
			}
		})
	}
}

func TestQueryWordsKeepsFirstDistinctWords(t *testing.T) {
	var query strings.Builder
	query.WriteString("THE CAFÉS cafés services Service ")
	for i := range 70 {
		fmt.Fprintf(&query, "token%04d token%04d ", i, i)
	}
	q := queryWords(query.String())
	if len(q) != 64 || q["café"] != 0 || q["service"] != 1 || q["token0061"] != 63 {
		t.Fatalf("unexpected first words: %v", q)
	}
	if _, ok := q["token0062"]; ok {
		t.Fatalf("kept a word beyond the limit: %v", q)
	}
}
