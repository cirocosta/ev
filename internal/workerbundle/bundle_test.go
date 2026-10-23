package workerbundle

import (
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"testing"
)

func fixture(t *testing.T, targets map[string]string) (string, string) {
	t.Helper()
	bin := t.TempDir()
	data, err := json.Marshal(Manifest{Nonce: "test", Targets: targets})
	if err != nil {
		t.Fatal(err)
	}
	id := fmt.Sprintf("%x", sha256.Sum256(data))
	dir := filepath.Join(bin, "ev-workers", id)
	if err := os.MkdirAll(filepath.Join(dir, "linux-arm64"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "manifest.json"), data, 0o644); err != nil {
		t.Fatal(err)
	}
	return bin, id
}

func TestOpenAt(t *testing.T) {
	payload := []byte("worker executable")
	hash := fmt.Sprintf("%x", sha256.Sum256(payload))
	for _, tc := range []string{"valid", "artifact tamper", "missing artifact", "manifest tamper", "missing manifest", "missing target", "invalid digest", "symlink artifact"} {
		t.Run(tc, func(t *testing.T) {
			targets := map[string]string{"linux-arm64": hash}
			if tc == "missing target" {
				delete(targets, "linux-arm64")
			}
			if tc == "invalid digest" {
				targets["linux-arm64"] = "invalid"
			}
			bin, id := fixture(t, targets)
			dir := filepath.Join(bin, "ev-workers", id)
			path := filepath.Join(dir, "linux-arm64", "ev")
			if err := os.WriteFile(path, payload, 0o755); err != nil {
				t.Fatal(err)
			}
			switch tc {
			case "artifact tamper":
				if err := os.WriteFile(path, []byte("bad"), 0o755); err != nil {
					t.Fatal(err)
				}
			case "missing artifact":
				if err := os.Remove(path); err != nil {
					t.Fatal(err)
				}
			case "manifest tamper":
				if err := os.WriteFile(
					filepath.Join(dir, "manifest.json"),
					[]byte(`{}`),
					0o644,
				); err != nil {
					t.Fatal(err)
				}
			case "missing manifest":
				if err := os.Remove(filepath.Join(dir, "manifest.json")); err != nil {
					t.Fatal(err)
				}
			case "symlink artifact":
				if err := os.Remove(path); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(filepath.Join(dir, "manifest.json"), path); err != nil {
					t.Fatal(err)
				}
			}
			a, err := OpenAt(bin, id, "linux", "arm64")
			if tc != "valid" {
				if err == nil {
					t.Fatal("expected rejection")
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			if a.Path != path || a.SHA256 != hash {
				t.Fatalf("wrong artifact: %+v", a)
			}
		})
	}
}

func TestInvalidRequests(t *testing.T) {
	for _, id := range []string{"", "../escape", "ABCDEF", string(make([]byte, 64))} {
		t.Run(fmt.Sprintf("ID-%q", id), func(t *testing.T) {
			if _, err := OpenAt(t.TempDir(), id, "linux", "arm64"); err == nil {
				t.Fatal("accepted invalid ID")
			}
		})
	}
	for _, target := range [][2]string{{"windows", "amd64"}, {"linux", "386"}, {"../linux", "arm64"}} {
		t.Run(target[0]+"-"+target[1], func(t *testing.T) {
			if _, err := OpenAt(
				t.TempDir(),
				fmt.Sprintf("%064d", 0),
				target[0],
				target[1],
			); err == nil {
				t.Fatal("accepted invalid target")
			}
		})
	}
}

func TestManifestCannotBeRebound(t *testing.T) {
	bin, id := fixture(t, map[string]string{"linux-arm64": fmt.Sprintf("%064d", 0)})
	newID := fmt.Sprintf("%064d", 1)
	if err := os.Rename(
		filepath.Join(bin, "ev-workers", id),
		filepath.Join(bin, "ev-workers", newID),
	); err != nil {
		t.Fatal(err)
	}
	if _, err := OpenAt(bin, newID, "linux", "arm64"); err == nil {
		t.Fatal("accepted manifest under different identity")
	}
}
