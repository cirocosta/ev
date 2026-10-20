package project

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"sync"
	"syscall"
	"testing"
	"time"
)

func TestCatalogMutationConcurrent(t *testing.T) {
	path := filepath.Join(t.TempDir(), "settings.json")
	original := []byte(`{"theme":{"color":"blue"},"projects":{}}`)
	if err := os.WriteFile(path, original, 0o600); err != nil {
		t.Fatal(err)
	}
	var wg sync.WaitGroup
	for i := range 12 {
		wg.Go(func() {
			d := Definition{Repository: "/tmp/repo", BaseBranch: "main"}
			if err := Mutate(
				context.Background(),
				path,
				fmt.Sprintf("p%d", i),
				&d,
				nil,
			); err != nil {
				t.Error(err)
			}
		})
	}
	wg.Wait()
	catalog, err := Load(path)
	if err != nil || len(catalog) != 12 {
		t.Fatalf("catalog=%v err=%v", catalog, err)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var settings map[string]json.RawMessage
	if err := json.Unmarshal(data, &settings); err != nil {
		t.Fatal(err)
	}
	var theme bytes.Buffer
	if err := json.Compact(&theme, settings["theme"]); err != nil ||
		theme.String() != `{"color":"blue"}` {
		t.Fatalf("unrelated settings changed: %s", data)
	}
	if !bytes.HasPrefix(data, []byte("{\n  \"")) {
		t.Fatalf("settings are not indented for people: %s", data)
	}
	d := catalog["p0"]
	if err := Mutate(context.Background(), path, "p0", nil, &d); err != nil {
		t.Fatal(err)
	}
	if err := Mutate(
		context.Background(),
		path,
		"p0",
		nil,
		&d,
	); !errors.Is(
		err,
		ErrCatalogConflict,
	) {
		t.Fatalf("stale removal: %v", err)
	}
}

func TestCatalogMutationUnsafeSettings(t *testing.T) {
	for _, kind := range []string{"malformed", "duplicate", "symlink", "lock-symlink", "lock-directory", "lock-fifo", "lock-hardlink", "lock-writable", "directory", "fifo", "hardlink", "writable"} {
		t.Run(kind, func(t *testing.T) {
			dir := t.TempDir()
			path := filepath.Join(dir, "settings.json")
			data := []byte(`{"theme":true}`)
			if err := os.WriteFile(path, data, 0o600); err != nil {
				t.Fatal(err)
			}
			switch kind {
			case "malformed":
				data = []byte(`{"projects":`)
				_ = os.WriteFile(path, data, 0o600)
			case "duplicate":
				data = []byte(`{"theme":1,"theme":2}`)
				_ = os.WriteFile(path, data, 0o600)
			case "symlink":
				_ = os.Rename(path, path+".target")
				_ = os.Symlink(path+".target", path)
			case "lock-symlink":
				_ = os.Symlink(path, path+".lock")
			case "lock-directory":
				if err := os.Mkdir(path+".lock", 0o700); err != nil {
					t.Fatal(err)
				}
			case "lock-fifo":
				if err := syscall.Mkfifo(path+".lock", 0o600); err != nil {
					t.Fatal(err)
				}
			case "lock-hardlink":
				if err := os.Link(path, path+".lock"); err != nil {
					t.Fatal(err)
				}
			case "lock-writable":
				if err := os.WriteFile(path+".lock", nil, 0o666); err != nil {
					t.Fatal(err)
				}
				if err := os.Chmod(path+".lock", 0o666); err != nil {
					t.Fatal(err)
				}
			case "directory":
				_ = os.Remove(path)
				_ = os.Mkdir(path, 0o700)
			case "fifo":
				_ = os.Remove(path)
				if err := syscall.Mkfifo(path, 0o600); err != nil {
					t.Fatal(err)
				}
			case "hardlink":
				_ = os.Link(path, path+".link")
			case "writable":
				_ = os.Chmod(path, 0o666)
			}
			d := Definition{Repository: "/tmp/repo", BaseBranch: "main"}
			if err := Mutate(context.Background(), path, "sample", &d, nil); err == nil {
				t.Fatal("unsafe mutation succeeded")
			}
			if kind == "malformed" || kind == "duplicate" || kind == "lock-symlink" {
				got, _ := os.ReadFile(path)
				if string(got) != string(data) {
					t.Fatal("settings overwritten")
				}
			}
		})
	}
}

func TestCatalogMutationProcesses(t *testing.T) {
	if path := os.Getenv("EV_CATALOG_TEST_PATH"); path != "" {
		d := Definition{Repository: "/tmp/repo", BaseBranch: "main"}
		if err := Mutate(
			context.Background(),
			path,
			os.Getenv("EV_CATALOG_TEST_ALIAS"),
			&d,
			nil,
		); err != nil {
			t.Fatal(err)
		}
		return
	}
	path := filepath.Join(t.TempDir(), "settings.json")
	var commands []*exec.Cmd
	for i := range 6 {
		cmd := exec.Command(os.Args[0], "-test.v", "-test.run=^TestCatalogMutationProcesses$")
		cmd.Env = append(
			os.Environ(),
			"EV_CATALOG_TEST_PATH="+path,
			fmt.Sprintf("EV_CATALOG_TEST_ALIAS=p%d", i),
		)
		if err := cmd.Start(); err != nil {
			t.Fatal(err)
		}
		commands = append(commands, cmd)
	}
	for _, cmd := range commands {
		if err := cmd.Wait(); err != nil {
			t.Error(err)
		}
	}
	catalog, err := Load(path)
	if err != nil || len(catalog) != 6 {
		t.Fatalf("catalog=%v err=%v", catalog, err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Fatalf("settings permissions: %v", info.Mode())
	}
}

func TestCatalogMutationLockCancellation(t *testing.T) {
	root, err := os.OpenRoot(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = root.Close() }()
	lock, err := catalogLock(context.Background(), root, "settings.json.lock")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = lock.Close() }()
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Millisecond)
	defer cancel()
	if _, err := catalogLock(
		ctx,
		root,
		"settings.json.lock",
	); !errors.Is(
		err,
		context.DeadlineExceeded,
	) {
		t.Fatalf("lock cancellation: %v", err)
	}
}

func TestCatalogLockConcurrentCreation(t *testing.T) {
	for round := range 30 {
		t.Run(fmt.Sprint(round), func(t *testing.T) {
			dir := t.TempDir()
			start := make(chan struct{})
			var wg sync.WaitGroup
			for range 12 {
				wg.Go(func() {
					root, err := os.OpenRoot(dir)
					if err != nil {
						t.Error(err)
						return
					}
					defer func() { _ = root.Close() }()
					<-start
					f, err := openCatalogLock(root, "settings.json.lock")
					if err != nil {
						t.Error(err)
						return
					}
					_ = f.Close()
				})
			}
			close(start)
			wg.Wait()
		})
	}
}
