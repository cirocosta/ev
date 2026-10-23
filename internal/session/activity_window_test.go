package session

import (
	"testing"
	"time"
)

func TestActivityWindowOwnsRetainedSpans(t *testing.T) {
	at := time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)
	spans := []Span{
		{Name: "old", End: at.Add(-time.Second)},
		{Name: "open"},
		{Name: "boundary", End: at},
		{Name: "new", End: at.Add(time.Second)},
	}
	got := within(spans, at)
	if len(got) != 2 || got[0].Name != "open" || got[1].Name != "new" {
		t.Fatalf("window = %#v", got)
	}
	got[0].Name = "changed"
	if spans[1].Name != "open" {
		t.Fatal("window aliases tracker storage")
	}
	if got := within(spans, at.Add(time.Hour)); len(got) != 1 || got[0].Name != "open" {
		t.Fatalf("open span = %#v", got)
	}
	if got := within(nil, at); got != nil {
		t.Fatalf("nil window = %#v", got)
	}
	if got := within([]Span{{End: at}}, at); got == nil || len(got) != 0 {
		t.Fatalf("empty window = %#v", got)
	}
}
