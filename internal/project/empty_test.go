package project

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func emptyFixture(t *testing.T) (*Provisioner, *event.WorkspaceIntent) {
	t.Helper()
	p, err := NewProvisioner(filepath.Join(t.TempDir(), "managed"))
	if err != nil {
		t.Fatal(err)
	}
	id := strings.Repeat("a", 32)
	path, err := p.Path(id)
	if err != nil {
		t.Fatal(err)
	}
	return p, &event.WorkspaceIntent{
		Materialization: "empty-v1",
		ID:              id,
		Path:            path,
		RequestHash:     strings.Repeat("b", 64),
	}
}

func TestEmptyPublicationRecovery(t *testing.T) {
	for _, phase := range []string{"built", "published"} {
		t.Run(phase, func(t *testing.T) {
			p, w := emptyFixture(t)
			injected := errors.New("interrupted")
			p.checkpoint = func(got string) error {
				if got == phase {
					return injected
				}
				return nil
			}
			if err := p.Checkout(context.Background(), w, "", ""); !errors.Is(err, injected) {
				t.Fatalf("checkpoint: %v", err)
			}
			restarted, err := NewProvisioner(p.root)
			if err != nil {
				t.Fatal(err)
			}
			if err := restarted.Checkout(context.Background(), w, "", ""); err != nil {
				t.Fatal(err)
			}
			entries, err := os.ReadDir(w.Path)
			if err != nil || len(entries) != 0 {
				t.Fatalf("not empty: %v %v", entries, err)
			}
			if err := restarted.Verify(w, ""); err != nil {
				t.Fatal(err)
			}
		})
	}
}

func TestEmptyRejectsForeignAndSymlinkPaths(t *testing.T) {
	for _, kind := range []string{"foreign", "symlink", "replaced", "owner-symlink", "container-symlink"} {
		t.Run(kind, func(t *testing.T) {
			p, w := emptyFixture(t)
			foreign := t.TempDir()
			switch kind {
			case "foreign":
				if err := os.Mkdir(w.Path, 0o700); err != nil {
					t.Fatal(err)
				}
			case "symlink":
				if err := os.Symlink(foreign, w.Path); err != nil {
					t.Fatal(err)
				}
			case "replaced":
				if err := p.Checkout(context.Background(), w, "", ""); err != nil {
					t.Fatal(err)
				}
				if err := os.Rename(w.Path, w.Path+".old"); err != nil {
					t.Fatal(err)
				}
				if err := os.Mkdir(w.Path, 0o700); err != nil {
					t.Fatal(err)
				}
			case "owner-symlink":
				if err := p.Checkout(context.Background(), w, "", ""); err != nil {
					t.Fatal(err)
				}
				path := p.emptyOwnerPath(w)
				if err := os.Rename(path, path+".old"); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(path+".old", path); err != nil {
					t.Fatal(err)
				}
			case "container-symlink":
				path := filepath.Join(p.root, "empty-owners")
				if err := os.Remove(path); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(foreign, path); err != nil {
					t.Fatal(err)
				}
			}
			if err := p.Checkout(context.Background(), w, "", ""); err == nil {
				t.Fatal("adopted foreign workspace")
			}
		})
	}
}
