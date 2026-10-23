//go:build linux && amd64

package microvm

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"
)

func preparedConfig(t *testing.T, c Config) Prepared {
	t.Helper()
	var files []*os.File
	for _, path := range []string{c.Executable, c.Kernel} {
		file, err := os.Open(path)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = file.Close() })
		files = append(files, file)
	}
	return Prepared{
		Executable: files[0], ExecutableSize: fileIdentity(t, c.Executable).Size,
		Kernel: files[1], KernelSize: fileIdentity(t, c.Kernel).Size,
		Root: fileIdentity(t, c.RootDisk), Data: fileIdentity(t, c.DataDisk),
	}
}

func fileIdentity(t *testing.T, path string) FileIdentity {
	t.Helper()
	var stat unix.Stat_t
	if err := unix.Stat(path, &stat); err != nil {
		t.Fatal(err)
	}
	return FileIdentity{stat.Dev, stat.Ino, stat.Size}
}

func TestPreparedLaunchConsumesPinnedAssets(t *testing.T) {
	c := processConfig(t)
	c.Executable = filepath.Join(filepath.Dir(c.DataDisk), "fixture")
	cmd := exec.Command("go", "build", "-o", c.Executable, "./testdata/firecracker-api")
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("build binary fixture: %v\n%s", err, out)
	}
	p := preparedConfig(t, c)
	executable := fileIdentity(t, c.Executable)
	kernel := fileIdentity(t, c.Kernel)
	for _, path := range []string{c.Executable, c.Kernel} {
		if err := os.Rename(path, path+".verified"); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(
			path,
			[]byte("replacement must not be consumed"),
			0o700,
		); err != nil {
			t.Fatal(err)
		}
	}
	runtime, err := StartPrepared(t.Context(), c, p)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = runtime.Close() })
	for name, want := range map[string]FileIdentity{
		"exe": executable, "fd/6": executable, "fd/5": kernel, "fd/3": p.Root, "fd/4": p.Data,
	} {
		got := fileIdentity(t, fmt.Sprintf("/proc/%d/%s", runtime.PID(), name))
		if got != want {
			t.Fatalf("child %s identity = %+v, want %+v", name, got, want)
		}
	}
	if err := runtime.Close(); err != nil {
		t.Fatal(err)
	}
	for _, file := range []*os.File{p.Executable, p.Kernel} {
		if _, err := file.Stat(); err != nil {
			t.Fatalf("launch consumed caller's asset handle: %v", err)
		}
	}
}

func TestPreparedLaunchRefusesChangedStorage(t *testing.T) {
	for _, kind := range []string{"root replacement", "data replacement", "resize", "alias", "wrong asset size", "closed asset"} {
		t.Run(kind, func(t *testing.T) {
			c := processConfig(t)
			p := preparedConfig(t, c)
			switch kind {
			case "root replacement", "data replacement":
				path := c.DataDisk
				if kind == "root replacement" {
					path = c.RootDisk
				}
				if err := os.Rename(path, path+".retained"); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(path, []byte(filepath.Base(path)), 0o600); err != nil {
					t.Fatal(err)
				}
			case "resize":
				if err := os.Truncate(c.DataDisk, p.Data.Size+1); err != nil {
					t.Fatal(err)
				}
			case "alias":
				p.Data = p.Root
			case "wrong asset size":
				p.KernelSize++
			case "closed asset":
				_ = p.Executable.Close()
			}
			if runtime, err := StartPrepared(t.Context(), c, p); err == nil {
				_ = runtime.Close()
				t.Fatal("launched with changed prepared inputs")
			}
			if _, err := os.Stat(c.RuntimeDir); !os.IsNotExist(err) {
				t.Fatalf("invalid inputs created runtime directory: %v", err)
			}
			for _, path := range []string{c.RootDisk, c.DataDisk} {
				file, err := openRegular(path, true)
				if err != nil {
					t.Fatalf("failed launch retained disk lock: %v", err)
				}
				_ = file.Close()
			}
		})
	}
}
