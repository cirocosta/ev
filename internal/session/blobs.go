package session

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"image"
	"io"
	"io/fs"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/fsutil"
	"github.com/cirocosta/ev/internal/llm"

	// the image formats a session accepts.
	_ "image/gif"
	_ "image/jpeg"
	_ "image/png"
)

const (
	// MaxBlob bounds one attachment. Clients scale screenshots down
	// before they upload them.
	MaxBlob = 8 << 20
	// maxBlobs bounds the attachments of one session.
	maxBlobs = 128 << 20
	// MaxAttachments bounds the attachments of one input.
	MaxAttachments = 8
	maxName        = 100
	// maxSide bounds an image's width and height.
	maxSide = 8192
)

var (
	// ErrBlobsFull rejects an upload past a session's bound.
	ErrBlobsFull = errors.New(
		"the session's attachments reached their size limit; start a new session to send more",
	)
	errImageFormat = errors.New("attachments must be PNG, JPEG, or GIF images")
)

// blobs is the store of a session's attachments: files named by the hex
// SHA-256 of their bytes, in a directory next to the log. The log names
// them, so that it never holds their bytes. A file is written once and
// never changes; uploads that no input names stay until the session's
// files are removed.
type blobs struct {
	dir string
	// limit bounds the bytes of all stored files.
	limit int64
	// mu serializes uploads, so that the bound holds.
	mu sync.Mutex
}

// put stores data unless the store has it, and describes it.
func (b *blobs) put(data []byte) (llm.Attachment, error) {
	if len(data) > MaxBlob {
		return llm.Attachment{}, fmt.Errorf("an attachment may have at most %d MB", MaxBlob>>20)
	}
	a, err := describe(data)
	if err != nil {
		return a, err
	}
	sum := sha256.Sum256(data)
	a.Ref = hex.EncodeToString(sum[:])
	b.mu.Lock()
	defer b.mu.Unlock()
	path := filepath.Join(b.dir, a.Ref)
	if _, err := os.Stat(path); err == nil {
		return a, nil
	}
	used, err := b.used()
	if err != nil {
		return a, err
	}
	if used+int64(len(data)) > b.limit {
		return a, ErrBlobsFull
	}
	if err := os.MkdirAll(b.dir, 0o700); err != nil {
		return a, err
	}
	return a, fsutil.Replace(context.Background(), path, data)
}

// used sums the sizes of the stored files.
func (b *blobs) used() (int64, error) {
	entries, err := os.ReadDir(b.dir)
	if errors.Is(err, fs.ErrNotExist) {
		return 0, nil
	}
	if err != nil {
		return 0, err
	}
	var total int64
	for _, entry := range entries {
		if info, err := entry.Info(); err == nil {
			total += info.Size()
		}
	}
	return total, nil
}

// get reads a stored attachment by its ref.
func (b *blobs) get(ref string) ([]byte, error) {
	if !validRef(ref) {
		return nil, ErrNotFound
	}
	data, err := os.ReadFile(filepath.Join(b.dir, ref))
	if errors.Is(err, fs.ErrNotExist) {
		return nil, fmt.Errorf("%w: no attachment %s; upload it first", ErrNotFound, ref)
	}
	return data, err
}

// resolve checks that each attachment is stored and fills what the bytes
// say; only the name comes from the client.
func (b *blobs) resolve(attachments []llm.Attachment) ([]llm.Attachment, error) {
	if len(attachments) > MaxAttachments {
		return nil, fmt.Errorf("an input may have at most %d attachments", MaxAttachments)
	}
	var resolved []llm.Attachment
	for _, given := range attachments {
		a, err := b.stat(given.Ref)
		if err != nil {
			return nil, err
		}
		a.Ref, a.Name = given.Ref, cleanName(given.Name)
		resolved = append(resolved, a)
	}
	return resolved, nil
}

// stat describes a stored attachment from its header, without reading
// all of it.
func (b *blobs) stat(ref string) (llm.Attachment, error) {
	file, err := os.Open(filepath.Join(b.dir, ref))
	if !validRef(ref) || errors.Is(err, fs.ErrNotExist) {
		return llm.Attachment{}, fmt.Errorf("attachment %q was not uploaded to this session", ref)
	}
	if err != nil {
		return llm.Attachment{}, err
	}
	defer func() { _ = file.Close() }() // read-only.
	info, err := file.Stat()
	if err != nil {
		return llm.Attachment{}, err
	}
	return describeFrom(file, info.Size())
}

// describe reads the type, size, and dimensions of an image.
func describe(data []byte) (llm.Attachment, error) {
	return describeFrom(bytes.NewReader(data), int64(len(data)))
}

// describeFrom reads the type and dimensions of an image of size bytes
// from its header.
func describeFrom(r io.ReadSeeker, size int64) (llm.Attachment, error) {
	head := make([]byte, 512)
	n, err := io.ReadFull(r, head)
	if err != nil && !errors.Is(err, io.ErrUnexpectedEOF) {
		return llm.Attachment{}, errImageFormat
	}
	mime := http.DetectContentType(head[:n])
	switch mime {
	case "image/png", "image/jpeg", "image/gif":
	default:
		return llm.Attachment{}, errImageFormat
	}
	if _, err := r.Seek(0, io.SeekStart); err != nil {
		return llm.Attachment{}, err
	}
	config, _, err := image.DecodeConfig(r)
	if err != nil {
		return llm.Attachment{}, fmt.Errorf("%w: %w", errImageFormat, err)
	}
	if config.Width < 1 || config.Height < 1 || config.Width > maxSide || config.Height > maxSide {
		return llm.Attachment{}, fmt.Errorf(
			"an image may have at most %d pixels on a side",
			maxSide,
		)
	}
	return llm.Attachment{Mime: mime, Size: size, Width: config.Width, Height: config.Height}, nil
}

// cleanName keeps one short line of a name.
func cleanName(name string) string {
	name = strings.Join(strings.Fields(name), " ")
	if utf8.RuneCountInString(name) > maxName {
		name = string([]rune(name)[:maxName])
	}
	if name == "" {
		return "image"
	}
	return name
}

func validRef(ref string) bool {
	if len(ref) != 2*sha256.Size {
		return false
	}
	for _, c := range ref {
		if (c < '0' || c > '9') && (c < 'a' || c > 'f') {
			return false
		}
	}
	return true
}

func newBlobs(dir string) *blobs {
	return &blobs{dir: dir, limit: maxBlobs}
}
