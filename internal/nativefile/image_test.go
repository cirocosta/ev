//go:build darwin || linux

package nativefile

import (
	"bytes"
	"os"
	"path/filepath"
	"strconv"
	"testing"
)

func TestImageBoundedBinaryAndConfinement(t *testing.T) {
	root := t.TempDir()
	image := append([]byte("\x89PNG\r\n\x1a\n"), 0xff, 0, 0xfe)
	if err := os.WriteFile(filepath.Join(root, "image"), image, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join(root, "image"), filepath.Join(root, "link")); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(root, filepath.Join(root, "dirlink")); err != nil {
		t.Fatal(err)
	}
	read := func(path string) ([]byte, error) {
		h, err := Open(root, path)
		if err != nil {
			return nil, err
		}
		defer h.Close()
		return h.Image()
	}
	got, err := read("image")
	if err != nil || !bytes.Equal(got, image) {
		t.Fatalf("binary: %x %v", got, err)
	}
	for _, path := range []string{"../image", "/image", ".git/image", "link", "dirlink/image", "missing", "https://example.com/image"} {
		t.Run(path, func(t *testing.T) {
			if _, err := read(path); err == nil {
				t.Fatal("unsafe or missing path accepted")
			}
		})
	}
	for _, size := range []int{MaxImageSize, MaxImageSize + 1} {
		t.Run(strconv.Itoa(size), func(t *testing.T) {
			data := make([]byte, size)
			copy(data, image)
			if err := os.WriteFile(filepath.Join(root, "large"), data, 0o600); err != nil {
				t.Fatal(err)
			}
			got, err := read("large")
			if size == MaxImageSize {
				if err != nil || len(got) != size {
					t.Fatalf("boundary: %d %v", len(got), err)
				}
			} else if err == nil {
				t.Fatal("oversize accepted")
			}
		})
	}
	for _, data := range []string{"plain text", "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"} {
		if err := os.WriteFile(filepath.Join(root, "invalid"), []byte(data), 0o600); err != nil {
			t.Fatal(err)
		}
		if _, err := read("invalid"); err == nil {
			t.Fatal("non-raster accepted")
		}
	}
}

func TestImageRejectsHardLinkOutsideRoot(t *testing.T) {
	root := t.TempDir()
	outside := filepath.Join(t.TempDir(), "outside.png")
	if err := os.WriteFile(outside, []byte("\x89PNG\r\n\x1a\nprivate"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Link(outside, filepath.Join(root, "image.png")); err != nil {
		t.Fatal(err)
	}
	h, err := Open(root, "image.png")
	if err != nil {
		t.Fatal(err)
	}
	defer h.Close()
	if data, err := h.Image(); err == nil || len(data) != 0 {
		t.Fatalf("hard-linked image exposed outside bytes: %x, error: %v", data, err)
	}
}
