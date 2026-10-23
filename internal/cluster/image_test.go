package cluster

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"testing"

	"github.com/cirocosta/ev/internal/microvm"
)

func testImageRecipe() imageRecipe {
	return imageRecipe{
		Schema: 1, Platform: "linux/amd64", BootAPI: 1, VMMVersion: microvm.Version,
		VMM:        imageContent{SHA256: strings.Repeat("a", 64), Bytes: 1024},
		Kernel:     imageContent{SHA256: strings.Repeat("b", 64), Bytes: 2048},
		Root:       imageContent{SHA256: strings.Repeat("c", 64), Bytes: 4096},
		GuestBuild: "1e7db69", GuestAPI: 1,
	}
}

func TestImageRecipeConcurrentPublication(t *testing.T) {
	dir := t.TempDir()
	want := testImageRecipe()
	var wg sync.WaitGroup
	ids := make(chan string, 8)
	for range cap(ids) {
		wg.Go(func() {
			id, err := writeImageRecipe(dir, want)
			if err != nil {
				t.Error(err)
				return
			}
			ids <- id
		})
	}
	wg.Wait()
	close(ids)
	first := ""
	for id := range ids {
		if first != "" && id != first {
			t.Fatalf("identical recipes published different identities: %s / %s", first, id)
		}
		first = id
	}
	got, err := readImageRecipe(dir, first)
	if err != nil || got != want {
		t.Fatalf("published recipe: %+v, %v", got, err)
	}
	entries, err := os.ReadDir(dir)
	if err != nil || len(entries) != 1 || entries[0].Name() != first {
		t.Fatalf("publication left unexpected files: %v, %v", entries, err)
	}
	before, err := os.Stat(filepath.Join(dir, first))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := writeImageRecipe(dir, want); err != nil {
		t.Fatal(err)
	}
	after, err := os.Stat(filepath.Join(dir, first))
	if err != nil || !os.SameFile(before, after) {
		t.Fatalf("idempotent publication replaced existing inode: %v", err)
	}
}

func TestImageRecipeRejectsAmbiguousEncoding(t *testing.T) {
	canonical, err := encodeImageRecipe(testImageRecipe())
	if err != nil {
		t.Fatal(err)
	}
	for name, data := range map[string][]byte{
		"duplicate":      bytes.Replace(canonical, []byte(`"schema":1`), []byte(`"schema":1,"schema":1`), 1),
		"case alias":     bytes.Replace(canonical, []byte(`"schema"`), []byte(`"SCHEMA"`), 1),
		"escaped alias":  bytes.Replace(canonical, []byte(`"schema"`), []byte(`"\u0073chema"`), 1),
		"unknown":        bytes.Replace(canonical, []byte(`"schema":1`), []byte(`"extra":true,"schema":1`), 1),
		"trailing event": append(bytes.Clone(canonical), canonical...),
		"padding":        append(bytes.Clone(canonical), ' '),
		"no newline":     bytes.TrimSuffix(canonical, []byte{'\n'}),
	} {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			id := fmt.Sprintf("%x", sha256.Sum256(data))
			if err := os.WriteFile(filepath.Join(dir, id), data, 0o600); err != nil {
				t.Fatal(err)
			}
			if _, err := readImageRecipe(dir, id); err == nil {
				t.Fatal("accepted ambiguous recipe despite matching digest")
			}
		})
	}
}

func TestImageRecipeDoesNotRepairCorruption(t *testing.T) {
	dir := t.TempDir()
	want := testImageRecipe()
	id, err := writeImageRecipe(dir, want)
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, id)
	corrupt := []byte("retained corrupt input\n")
	if err := os.WriteFile(path, corrupt, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := readImageRecipe(dir, id); err == nil {
		t.Fatal("accepted corrupted content-addressed recipe")
	}
	if _, err := writeImageRecipe(dir, want); err == nil {
		t.Fatal("replaced corrupted recipe during retry")
	}
	got, err := os.ReadFile(path)
	if err != nil || !bytes.Equal(got, corrupt) {
		t.Fatalf("corrupt input modified: %q, %v", got, err)
	}
}

func TestImageRecipeRefusesUnsafeFiles(t *testing.T) {
	data, err := encodeImageRecipe(testImageRecipe())
	if err != nil {
		t.Fatal(err)
	}
	id := fmt.Sprintf("%x", sha256.Sum256(data))
	for _, kind := range []string{"symlink", "fifo", "directory", "public", "oversize"} {
		t.Run(kind, func(t *testing.T) {
			dir := t.TempDir()
			path := filepath.Join(dir, id)
			switch kind {
			case "symlink":
				target := filepath.Join(t.TempDir(), "valid")
				if err := os.WriteFile(target, data, 0o600); err != nil {
					t.Fatal(err)
				}
				err = os.Symlink(target, path)
			case "fifo":
				err = syscall.Mkfifo(path, 0o600)
			case "directory":
				err = os.Mkdir(path, 0o700)
			case "public":
				err = os.WriteFile(path, data, 0o644)
			case "oversize":
				err = os.WriteFile(path, bytes.Repeat([]byte{'x'}, maxImageRecipeBytes+1), 0o600)
			}
			if err != nil {
				t.Fatal(err)
			}
			if _, err := readImageRecipe(dir, id); err == nil {
				t.Fatal("accepted unsafe recipe file")
			}
			if _, err := writeImageRecipe(dir, testImageRecipe()); err == nil {
				t.Fatal("publication accepted unsafe existing file")
			}
		})
	}
	for _, bad := range []string{"", "../outside", strings.Repeat("A", 64), strings.Repeat("g", 64)} {
		if _, err := readImageRecipe(t.TempDir(), bad); err == nil {
			t.Fatalf("accepted invalid image identity %q", bad)
		}
	}
}

func TestImageRecipeRejectsUnsupportedInputs(t *testing.T) {
	for _, change := range []func(*imageRecipe){
		func(r *imageRecipe) { r.Schema++ },
		func(r *imageRecipe) { r.Platform = "linux/arm64" },
		func(r *imageRecipe) { r.BootAPI++ },
		func(r *imageRecipe) { r.VMMVersion = "future" },
		func(r *imageRecipe) { r.Root.SHA256 = "invalid" },
		func(r *imageRecipe) { r.Kernel.Bytes = 0 },
		func(r *imageRecipe) { r.Root.Bytes = 1 << 40 },
		func(r *imageRecipe) { r.GuestBuild = "unsafe\ntext" },
		func(r *imageRecipe) { r.GuestAPI = 0 },
	} {
		dir := t.TempDir()
		recipe := testImageRecipe()
		change(&recipe)
		if _, err := writeImageRecipe(dir, recipe); err == nil {
			t.Fatalf("accepted unsupported recipe %+v", recipe)
		}
		entries, err := os.ReadDir(dir)
		if err != nil || len(entries) != 0 {
			t.Fatalf("invalid recipe had publication effects: %v, %v", entries, err)
		}
	}
}
