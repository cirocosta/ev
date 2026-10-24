package term

import (
	"bytes"
	"strings"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestUserImagesShowAsLabels(t *testing.T) {
	var out bytes.Buffer
	v := NewView(&out, ViewOptions{})
	err := v.Apply(event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.User, Text: "see", Attachments: []llm.Attachment{
			{Name: "Screenshot 1", Size: 1258291},
			{Name: "a\x1b.png", Size: 839680},
		}},
	}})
	if err != nil {
		t.Fatal(err)
	}
	want := "> see\n  [image: Screenshot 1, 1.2 MB]\n  [image: a.png, 820 KB]\n"
	if !strings.Contains(out.String(), want) {
		t.Fatalf("got %q, want %q", out.String(), want)
	}
}
