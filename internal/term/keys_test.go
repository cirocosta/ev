package term

import (
	"testing"
)

func kinds(keys []Key) []int {
	out := make([]int, len(keys))
	for i, k := range keys {
		out[i] = k.Kind
	}
	return out
}

func TestDecoderKeys(t *testing.T) {
	var d Decoder
	keys := d.Feed([]byte("a\r\t\x1b[A\x1b[1;5C\x7f\x03é"))
	want := []int{
		KeyRune,
		KeyEnter,
		KeyTab,
		KeyUp,
		KeyWordRight,
		KeyBackspace,
		KeyInterrupt,
		KeyRune,
	}
	got := kinds(keys)
	if len(got) != len(want) {
		t.Fatalf("keys = %v", got)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("keys = %v, want %v", got, want)
		}
	}
	if keys[7].Rune != 'é' {
		t.Fatalf("rune = %q", keys[7].Rune)
	}
}

func TestDecoderWaitsForSplitInput(t *testing.T) {
	var d Decoder
	if keys := d.Feed([]byte("\x1b")); len(keys) != 0 || !d.Pending() {
		t.Fatalf("lone escape = %v", keys)
	}
	if keys := d.Feed([]byte("[B")); len(keys) != 1 || keys[0].Kind != KeyDown {
		t.Fatalf("split sequence = %v", keys)
	}
	if keys := d.Feed([]byte{0xc3}); len(keys) != 0 {
		t.Fatalf("half rune = %v", keys)
	}
	if keys := d.Feed([]byte{0xa9}); len(keys) != 1 || keys[0].Rune != 'é' {
		t.Fatalf("whole rune = %v", keys)
	}
	d.Feed([]byte("\x1b"))
	if keys := d.Flush(); len(keys) != 1 || keys[0].Kind != KeyEsc {
		t.Fatalf("flushed = %v", keys)
	}
}

func TestDecoderPaste(t *testing.T) {
	var d Decoder
	keys := d.Feed([]byte("\x1b[200~line one\r\nline\x1b[20"))
	if len(keys) != 0 {
		t.Fatalf("partial paste = %v", keys)
	}
	keys = d.Feed([]byte("1~x"))
	if len(keys) != 2 || keys[0].Kind != KeyPaste || keys[0].Text != "line one\r\nline" ||
		keys[1].Rune != 'x' {
		t.Fatalf("paste = %+v", keys)
	}
}
