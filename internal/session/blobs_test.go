package session

import (
	"bytes"
	"errors"
	"image"
	"image/png"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
)

func pngOf(t *testing.T, width, height int) []byte {
	t.Helper()
	var buf bytes.Buffer
	if err := png.Encode(&buf, image.NewGray(image.Rect(0, 0, width, height))); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

// TestAnAttachmentReachesTheModelByRef checks the path of an image: the
// store describes it, the input and the user message name it with what
// the server read from its bytes, the log never holds the bytes, and the
// model request can read them, also after the session loads again.
func TestAnAttachmentReachesTheModelByRef(t *testing.T) {
	h := newHarness(t, say("a gray square"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	data := pngOf(t, 300, 200)
	stored, err := s.PutBlob(data)
	if err != nil {
		t.Fatal(err)
	}
	if stored.Mime != "image/png" || stored.Width != 300 || stored.Height != 200 ||
		stored.Size != int64(len(data)) || len(stored.Ref) != 64 {
		t.Fatalf("stored = %+v", stored)
	}
	// a client's claims about the image are replaced; its name is kept.
	err = s.Submit("a", event.Input{
		ID: event.NewID(), Mode: event.Queue, Text: "what is this?",
		Attachments: []llm.Attachment{{Ref: stored.Ref, Name: " Screenshot\n1 ", Width: 9}},
	})
	if err != nil {
		t.Fatal(err)
	}
	want := stored
	want.Name = "Screenshot 1"
	if got := await(t, sub, event.TypeInput).Input.Attachments; len(got) != 1 || got[0] != want {
		t.Fatalf("input attachments = %+v", got)
	}
	await(t, sub, event.TypeTurnEnd)
	request := h.model.request(0)
	last := request.Messages[len(request.Messages)-1]
	if len(last.Attachments) != 1 || last.Attachments[0] != want {
		t.Fatalf("model message = %+v", last)
	}
	if got, err := request.Blob(want.Ref); err != nil || !bytes.Equal(got, data) {
		t.Fatalf("blob = %d bytes, %v", len(got), err)
	}
	id := s.Info().ID
	log, err := os.ReadFile(h.manager.path(id))
	if err != nil {
		t.Fatal(err)
	}
	// durable prompt definitions are independent of the attachment payload.
	var conversationBytes int
	for _, line := range bytes.Split(log, []byte("\n")) {
		if !bytes.Contains(line, []byte(`"type":"prompt"`)) {
			conversationBytes += len(line)
		}
	}
	if conversationBytes > 4096 {
		t.Fatalf(
			"the conversation log has %d bytes; it should name the image, not hold it",
			conversationBytes,
		)
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	again, err := NewManager(*h.manager.deps)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = again.Shutdown() })
	loaded, err := again.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := loaded.Blob(want.Ref); err != nil || !bytes.Equal(got, data) {
		t.Fatalf("blob after load = %d bytes, %v", len(got), err)
	}
}

func TestBlobsRefuseWhatTheyCannotKeep(t *testing.T) {
	b := newBlobs(filepath.Join(t.TempDir(), "x.blobs"))
	if _, err := b.put([]byte("not an image")); !errors.Is(err, errImageFormat) {
		t.Fatalf("text: %v", err)
	}
	if _, err := b.put(make([]byte, MaxBlob+1)); err == nil {
		t.Fatal("an oversized blob was stored")
	}
	if _, err := b.put(pngOf(t, maxSide+1, 1)); err == nil {
		t.Fatal("an image wider than the limit was stored")
	}
	small := pngOf(t, 10, 10)
	b.limit = int64(len(small)) + 10
	first, err := b.put(small)
	if err != nil {
		t.Fatal(err)
	}
	// the same bytes again are already stored.
	if again, err := b.put(small); err != nil || again != first {
		t.Fatalf("again = %+v, %v", again, err)
	}
	if _, err := b.put(pngOf(t, 11, 10)); !errors.Is(err, ErrBlobsFull) {
		t.Fatalf("past the limit: %v", err)
	}
	for _, ref := range []string{"../x", strings.Repeat("A", 64), strings.Repeat("0", 64)} {
		if _, err := b.get(ref); !errors.Is(err, ErrNotFound) {
			t.Fatalf("get %q: %v", ref, err)
		}
	}
}

func TestSubmitRefusesAttachmentsItDoesNotHave(t *testing.T) {
	s := newHarness(t).create(event.FullAccess)
	err := s.Submit("a", event.Input{
		ID: event.NewID(), Mode: event.Queue, Text: "x",
		Attachments: []llm.Attachment{{Ref: strings.Repeat("ab", 32), Name: "a.png"}},
	})
	if err == nil || !strings.Contains(err.Error(), "was not uploaded") {
		t.Fatalf("unknown ref: %v", err)
	}
	if countType(s, event.TypeInput) != 0 {
		t.Fatal("refused input was recorded")
	}
}

// TestAFactAndAnImageReachTheModelTogether starts a turn with memory to
// recall and an image: the memory message comes first, then the user's
// message with its text and image.
func TestAFactAndAnImageReachTheModelTogether(t *testing.T) {
	h, store := newMemoryHarness(t, say("a gray square, and yes"))
	if _, err := store.Add(memory.Draft{
		Level: event.LevelProject,
		Scope: testProject,
		Text:  "Screenshots come from the staging app.",
	}, event.FactSource{Client: "person"}, false); err != nil {
		t.Fatal(err)
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	stored, err := s.PutBlob(pngOf(t, 40, 30))
	if err != nil {
		t.Fatal(err)
	}
	err = s.Submit("a", event.Input{
		ID: event.NewID(), Mode: event.Queue, Text: "is this staging?",
		Attachments: []llm.Attachment{{Ref: stored.Ref, Name: "Screenshot 1"}},
	})
	if err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	messages := h.model.request(0).Messages
	recalled := memoryMessages(messages)
	if len(recalled) != 1 || !strings.Contains(recalled[0], "staging app") {
		t.Fatalf("recalled %q", recalled)
	}
	last := messages[len(messages)-1]
	if last.Text != "is this staging?" || len(last.Attachments) != 1 ||
		last.Attachments[0].Ref != stored.Ref {
		t.Fatalf("the user's message = %+v", last)
	}
	if !event.IsMemory(messages[len(messages)-2].Text) {
		t.Fatalf("memory does not come right before the input: %+v", messages)
	}
}
