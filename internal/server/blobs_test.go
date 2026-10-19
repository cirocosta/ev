package server

import (
	"bytes"
	"encoding/json"
	"image"
	"image/png"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// TestBlobsUploadAndDownload checks that an uploaded image comes back
// described, downloads with its type, and that what is not an image, or
// not stored, is refused.
func TestBlobsUploadAndDownload(t *testing.T) {
	manager, _ := newManager(t)
	h := Handler(Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
	}, true, "")
	id := strings.Repeat("a", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	var data bytes.Buffer
	if err := png.Encode(&data, image.NewGray(image.Rect(0, 0, 4, 3))); err != nil {
		t.Fatal(err)
	}
	upload := func(body []byte) *httptest.ResponseRecorder {
		r := httptest.NewRequest(
			http.MethodPost,
			"/v1/sessions/"+id+"/blobs",
			bytes.NewReader(body),
		)
		r.Header.Set(HeaderClient, "test")
		r.Header.Set("Content-Type", "image/png")
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		return w
	}
	w := upload(data.Bytes())
	var stored llm.Attachment
	if err := json.NewDecoder(w.Body).Decode(&stored); err != nil || w.Code != http.StatusOK {
		t.Fatalf("upload = %d %v", w.Code, err)
	}
	if stored.Width != 4 || stored.Height != 3 || stored.Mime != "image/png" {
		t.Fatalf("stored = %+v", stored)
	}
	w = get(h, "/v1/sessions/"+id+"/blobs/"+stored.Ref, "test")
	if w.Code != http.StatusOK || !bytes.Equal(w.Body.Bytes(), data.Bytes()) ||
		w.Header().Get("Content-Type") != "image/png" {
		t.Fatalf("download = %d %q", w.Code, w.Header().Get("Content-Type"))
	}
	if w := upload([]byte("<html>")); w.Code != http.StatusBadRequest {
		t.Fatalf("html upload = %d %s", w.Code, w.Body)
	}
	if w := get(
		h,
		"/v1/sessions/"+id+"/blobs/"+strings.Repeat("0", 64),
		"test",
	); w.Code != http.StatusNotFound {
		t.Fatalf("unknown blob = %d", w.Code)
	}
	input := event.Input{
		ID: event.NewID(), Mode: event.Queue, Text: "see",
		Attachments: []llm.Attachment{{Ref: stored.Ref, Name: "Screenshot 1"}},
	}
	if w := post(t, h, "/v1/sessions/"+id+"/input", input); w.Code != http.StatusOK {
		t.Fatalf("input = %d %s", w.Code, w.Body)
	}
}
