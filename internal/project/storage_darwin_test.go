package project

import (
	"errors"
	"os"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"
)

func TestCloneDoesNotMaskOperationalErrors(t *testing.T) {
	srcPath, dstPath := canonicalTemp(t), canonicalTemp(t)
	src, err := openDirectory(srcPath)
	if err != nil {
		t.Fatal(err)
	}
	defer src.close()
	dst, err := openDirectory(dstPath)
	if err != nil {
		t.Fatal(err)
	}
	defer dst.close()
	if cloned, err := cloneRegular(src, dst, "missing"); cloned || !errors.Is(err, unix.ENOENT) {
		t.Fatalf("masked missing file: %v %v", cloned, err)
	}
	for _, d := range []string{srcPath, dstPath} {
		if err := os.WriteFile(filepath.Join(d, "existing"), []byte("keep"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if cloned, err := cloneRegular(src, dst, "existing"); cloned || !errors.Is(err, unix.EEXIST) {
		t.Fatalf("masked existing destination: %v %v", cloned, err)
	}
}
