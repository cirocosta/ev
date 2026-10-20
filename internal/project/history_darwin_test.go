package project

import (
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"
)

func objectCopyFixture(t *testing.T) (string, string, *os.File, *os.File) {
	t.Helper()
	source, dest := t.TempDir(), t.TempDir()
	in, err := os.Open(source)
	if err != nil {
		t.Fatal(err)
	}
	out, err := os.Open(dest)
	if err != nil {
		_ = in.Close()
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = in.Close(); _ = out.Close() })
	return source, dest, in, out
}

func writeObject(t *testing.T, path string, data []byte) {
	t.Helper()
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
}

func assertObject(t *testing.T, path string, want []byte) {
	t.Helper()
	got, err := os.ReadFile(path)
	if err != nil || !bytes.Equal(got, want) {
		t.Fatalf("object %s: data matches=%v, error=%v", path, bytes.Equal(got, want), err)
	}
}

func TestNativeObjectsHavePrivateMetadataAndWrites(t *testing.T) {
	for name, flag := range map[string]int{"append": unix.UF_APPEND, "immutable": unix.UF_IMMUTABLE} {
		t.Run(name, func(t *testing.T) { testNativeObjectMetadataAndWrites(t, flag) })
	}
}

func testNativeObjectMetadataAndWrites(t *testing.T, flag int) {
	t.Helper()
	source, dest, in, out := objectCopyFixture(t)
	data := bytes.Repeat([]byte("independent data\n"), 8192)
	original, copied := filepath.Join(source, "object"), filepath.Join(dest, "object")
	writeObject(t, original, data)
	if err := os.Chmod(original, 0o400); err != nil {
		t.Fatal(err)
	}
	if err := unix.Chflags(original, flag); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = unix.Chflags(original, 0) })
	cloned := false
	clone := func(src, dst *os.File, name string) error {
		err := cloneObject(src, dst, name)
		if errors.Is(err, unix.ENOTSUP) || errors.Is(err, unix.EXDEV) ||
			errors.Is(err, unix.ENOSYS) {
			t.Skip("test filesystem cannot clone files")
		}
		cloned = err == nil
		return err
	}
	if err := copyObjectDirectory(context.Background(), in, out, clone); err != nil {
		t.Fatal(err)
	}
	if !cloned {
		t.Fatal("native cloning was not exercised")
	}
	assertObject(t, copied, data)
	a, err := os.Stat(original)
	if err != nil {
		t.Fatal(err)
	}
	b, err := os.Stat(copied)
	if err != nil {
		t.Fatal(err)
	}
	if os.SameFile(a, b) || b.Mode().Perm() != 0o600 {
		t.Fatal("clone shares an inode or inherited restrictive permissions")
	}
	writeObject(t, copied, []byte("private edit"))
	assertObject(t, original, data)
	if err := os.Remove(copied); err != nil {
		t.Fatalf("clone inherited append/immutable flags: %v", err)
	}
}

func TestObjectCopyFallsBackOnlyWhenUnsupported(t *testing.T) {
	for _, cause := range []error{unix.ENOTSUP, unix.EXDEV, unix.ENOSYS, unix.ENOSPC, unix.EACCES, unix.EEXIST} {
		t.Run(cause.Error(), func(t *testing.T) {
			source, dest, in, out := objectCopyFixture(t)
			data := []byte("complete independent object")
			writeObject(t, filepath.Join(source, "object"), data)
			clone := func(*os.File, *os.File, string) error { return cause }
			err := copyObjectDirectory(context.Background(), in, out, clone)
			path := filepath.Join(dest, "object")
			if cause == unix.ENOTSUP || cause == unix.EXDEV || cause == unix.ENOSYS {
				if err != nil {
					t.Fatal(err)
				}
				assertObject(t, path, data)
				writeObject(t, path, []byte("private edit"))
				assertObject(t, filepath.Join(source, "object"), data)
				return
			}
			if !errors.Is(err, cause) {
				t.Fatalf("unexpected error: %v", err)
			}
			if _, err := os.Lstat(path); !os.IsNotExist(err) {
				t.Fatal("unexpected clone error was retried as a byte copy")
			}
		})
	}
}

func TestObjectCopyNeverReplacesDestination(t *testing.T) {
	for _, native := range []bool{false, true} {
		name := "fallback"
		if native {
			name = "native"
		}
		t.Run(name, func(t *testing.T) {
			source, dest, in, out := objectCopyFixture(t)
			writeObject(t, filepath.Join(source, "object"), []byte("source"))
			marker := []byte("unknown destination")
			writeObject(t, filepath.Join(dest, "object"), marker)
			clone := func(*os.File, *os.File, string) error { return unix.ENOTSUP }
			if native {
				clone = cloneObject
			}
			if err := copyObjectDirectory(context.Background(), in, out, clone); err == nil {
				t.Fatal("existing destination accepted")
			}
			assertObject(t, filepath.Join(dest, "object"), marker)
		})
	}
}

func TestObjectCopyRefusesLinksAndSpecialFiles(t *testing.T) {
	for _, kind := range []string{"file symlink", "directory symlink", "fifo"} {
		t.Run(kind, func(t *testing.T) {
			source, dest, in, out := objectCopyFixture(t)
			outside := t.TempDir()
			writeObject(t, filepath.Join(outside, "secret"), []byte("must not be copied"))
			path := filepath.Join(source, "object")
			var err error
			switch kind {
			case "file symlink":
				err = os.Symlink(filepath.Join(outside, "secret"), path)
			case "directory symlink":
				err = os.Symlink(outside, path)
			case "fifo":
				err = unix.Mkfifo(path, 0o600)
			}
			if err != nil {
				t.Fatal(err)
			}
			if err := copyObjectDirectory(context.Background(), in, out, cloneObject); err == nil {
				t.Fatal("link or special file accepted")
			}
			if entries, err := os.ReadDir(dest); err != nil || len(entries) != 0 {
				t.Fatal("unsafe object was copied", entries, err)
			}
		})
	}
}

func TestObjectCopyUsesOpenedDirectoriesAfterPathSwap(t *testing.T) {
	source, dest, in, out := objectCopyFixture(t)
	loose := filepath.Join(source, "ab")
	if err := os.Mkdir(loose, 0o700); err != nil {
		t.Fatal(err)
	}
	outside := t.TempDir()
	for _, name := range []string{"one", "two"} {
		writeObject(t, filepath.Join(loose, name), []byte("original "+name))
		writeObject(t, filepath.Join(outside, name), []byte("outside "+name))
	}
	swapped := false
	clone := func(src, dst *os.File, name string) error {
		if !swapped {
			swapped = true
			for _, root := range []string{source, dest} {
				if err := os.Rename(
					filepath.Join(root, "ab"),
					filepath.Join(root, "moved"),
				); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(outside, filepath.Join(root, "ab")); err != nil {
					t.Fatal(err)
				}
			}
		}
		return cloneObject(src, dst, name)
	}
	if err := copyObjectDirectory(context.Background(), in, out, clone); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"one", "two"} {
		assertObject(t, filepath.Join(dest, "moved", name), []byte("original "+name))
		assertObject(t, filepath.Join(outside, name), []byte("outside "+name))
	}
}

func TestObjectCopyCancellation(t *testing.T) {
	for _, duringCopy := range []bool{false, true} {
		name := "before traversal"
		if duringCopy {
			name = "before fallback transfer"
		}
		t.Run(name, func(t *testing.T) {
			source, _, in, out := objectCopyFixture(t)
			writeObject(t, filepath.Join(source, "object"), []byte("object"))
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			if !duringCopy {
				cancel()
			}
			clone := func(*os.File, *os.File, string) error {
				if !duringCopy {
					t.Fatal("copy started after cancellation")
				}
				cancel()
				return unix.EXDEV
			}
			if err := copyObjectDirectory(ctx, in, out, clone); !errors.Is(err, context.Canceled) {
				t.Fatal("cancellation was ignored", err)
			}
		})
	}
}

func TestObjectByteTransferStopsDuringCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	data := bytes.Repeat([]byte("x"), 1024*1024)
	source := cancelObjectRead{bytes.NewReader(data), cancel}
	var dest bytes.Buffer
	n, err := io.Copy(&dest, objectReader{ctx, source})
	if !errors.Is(err, context.Canceled) || n == 0 || n >= int64(len(data)) {
		t.Fatalf("canceled transfer: bytes=%d error=%v", n, err)
	}
}

type cancelObjectRead struct {
	io.Reader
	cancel context.CancelFunc
}

func (r cancelObjectRead) Read(buf []byte) (int, error) {
	n, err := r.Reader.Read(buf)
	r.cancel()
	return n, err
}
