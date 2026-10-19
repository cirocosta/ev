package session

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"image"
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
		data, err := b.get(given.Ref)
		if errors.Is(err, ErrNotFound) {
			return nil, fmt.Errorf("attachment %q was not uploaded to this session", given.Ref)
		}
		if err != nil {
			return nil, err
		}
		a, err := describe(data)
		if err != nil {
			return nil, err
		}
		a.Ref, a.Name = given.Ref, cleanName(given.Name)
		resolved = append(resolved, a)
	}
	return resolved, nil
}

// describe reads the type, size, and dimensions of an image.
func describe(data []byte) (llm.Attachment, error) {
	mime := http.DetectContentType(data)
	switch mime {
	case "image/png", "image/jpeg", "image/gif":
	default:
		return llm.Attachment{}, errImageFormat
	}
	config, _, err := image.DecodeConfig(bytes.NewReader(data))
	if err != nil {
		return llm.Attachment{}, fmt.Errorf("%w: %w", errImageFormat, err)
	}
	return llm.Attachment{
		Mime:   mime,
		Size:   int64(len(data)),
		Width:  config.Width,
		Height: config.Height,
	}, nil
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
