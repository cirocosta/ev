//go:build darwin || linux

package nativefile

import (
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"testing"

	"golang.org/x/sys/unix"
)

func TestListSafetyAndOrder(t *testing.T) {
	root := t.TempDir()
	for _, name := range []string{"z", "A", "b", ".env", ".ev-edit-temp"} {
		if err := os.WriteFile(filepath.Join(root, name), nil, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	for _, name := range []string{"dir", ".GiT"} {
		if err := os.Mkdir(filepath.Join(root, name), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	// a linked directory and a directory beneath it both exist, so
	// only the link itself can refuse them.
	outside := t.TempDir()
	if err := os.Mkdir(filepath.Join(outside, "sub"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(root, "link")); err != nil {
		t.Fatal(err)
	}
	if err := unix.Mkfifo(filepath.Join(root, "fifo"), 0o600); err != nil {
		t.Fatal(err)
	}
	got, err := List(root, "", false)
	if err != nil {
		t.Fatal(err)
	}
	want := []FileEntry{
		{"dir", true, ""},
		{".env", false, ""},
		{"A", false, ""},
		{"b", false, ""},
		{"z", false, ""},
	}
	if got.Path != "" || got.Truncated || !reflect.DeepEqual(got.Entries, want) {
		t.Fatalf("listing: %+v", got)
	}
	for _, path := range []string{"/tmp", "../", ".", "dir/..", "dir/", "a\\b", "a\x00b", ".GiT", "link", "link/sub", "z"} {
		t.Run(path, func(t *testing.T) {
			if _, err := List(root, path, false); err == nil {
				t.Fatal("unsafe directory accepted")
			}
		})
	}
	nested, err := List(root, "dir", false)
	if err != nil || nested.Path != "dir" || nested.Entries == nil || len(nested.Entries) != 0 {
		t.Fatalf("empty: %+v %v", nested, err)
	}
}

func TestListBounds(t *testing.T) {
	for _, filtered := range []bool{false, true} {
		t.Run(fmt.Sprint(filtered), func(t *testing.T) {
			root := t.TempDir()
			count := 4097
			prefix := "file"
			if filtered {
				count = 8193
				prefix = ".ev-edit-"
			}
			for i := 0; i < count; i++ {
				if err := os.WriteFile(
					filepath.Join(root, fmt.Sprintf("%s%05d", prefix, i)),
					nil,
					0o600,
				); err != nil {
					t.Fatal(err)
				}
			}
			got, err := List(root, "", false)
			if err != nil {
				t.Fatal(err)
			}
			want := 4096
			if filtered {
				want = 0
			}
			if !got.Truncated || len(got.Entries) != want {
				t.Fatalf("bounded: %d %v", len(got.Entries), got.Truncated)
			}
		})
	}
}

func TestListOmitsInvalidUTF8(t *testing.T) {
	root := t.TempDir()
	name := string([]byte{255})
	if err := os.WriteFile(filepath.Join(root, name), nil, 0o600); err != nil {
		t.Skipf("filesystem rejects invalid UTF-8 names: %v", err)
	}
	got, err := List(root, "", false)
	if err != nil || len(got.Entries) != 0 {
		t.Fatalf("invalid name: %+v %v", got, err)
	}
}

func TestEntryOrderByteTiebreak(t *testing.T) {
	if !entryLess(FileEntry{Name: "A"}, FileEntry{Name: "a"}) ||
		entryLess(FileEntry{Name: "a"}, FileEntry{Name: "A"}) {
		t.Fatal("case tie must use bytes")
	}
}
