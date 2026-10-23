// Package workerbundle verifies the immutable workers installed beside ev.
package workerbundle

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
)

// Artifact is a verified worker executable and its lowercase SHA-256 digest.
type Artifact struct {
	Path   string
	SHA256 string
}

// Manifest binds a random installation nonce and target digests to a bundle ID.
// The bundle ID is the SHA-256 of the exact manifest.json bytes.
type Manifest struct {
	Nonce   string            `json:"nonce"`
	Targets map[string]string `json:"targets"`
}

// Target reports whether an OS and architecture have bundled workers.
func Target(goos, goarch string) bool {
	return (goos == "linux" || goos == "darwin") && (goarch == "arm64" || goarch == "amd64")
}

// Open resolves a worker beside the running executable.
func Open(bundleID, goos, goarch string) (Artifact, error) {
	exe, err := os.Executable()
	if err != nil {
		return Artifact{}, err
	}
	exe, err = filepath.EvalSymlinks(exe)
	if err != nil {
		return Artifact{}, err
	}
	return OpenAt(filepath.Dir(exe), bundleID, goos, goarch)
}

// OpenAt resolves a worker beneath binDir/ev-workers for installation checks.
func OpenAt(binDir, bundleID, goos, goarch string) (Artifact, error) {
	a, err := openAt(binDir, bundleID, goos, goarch)
	if err != nil {
		return Artifact{}, fmt.Errorf(
			"worker bundle: %w; rerun make install on the local machine",
			err,
		)
	}
	return a, nil
}

func openAt(binDir, id, goos, goarch string) (Artifact, error) {
	if !digest(id) {
		return Artifact{}, fmt.Errorf("missing or invalid bundle ID")
	}
	if !Target(goos, goarch) {
		return Artifact{}, fmt.Errorf("unsupported target %s/%s", goos, goarch)
	}
	dir := filepath.Join(binDir, "ev-workers", id)
	data, err := readManifest(filepath.Join(dir, "manifest.json"))
	if err != nil {
		return Artifact{}, err
	}
	if fmt.Sprintf("%x", sha256.Sum256(data)) != id {
		return Artifact{}, fmt.Errorf("manifest does not match bundle ID")
	}
	var manifest Manifest
	if err := json.Unmarshal(data, &manifest); err != nil {
		return Artifact{}, fmt.Errorf("decode manifest: %w", err)
	}
	want := manifest.Targets[goos+"-"+goarch]
	if !digest(want) {
		return Artifact{}, fmt.Errorf("missing or invalid target digest")
	}
	path := filepath.Join(dir, goos+"-"+goarch, "ev")
	got, err := Hash(path)
	if err != nil {
		return Artifact{}, err
	}
	if got != want {
		return Artifact{}, fmt.Errorf("worker digest mismatch")
	}
	return Artifact{Path: path, SHA256: want}, nil
}

func readManifest(path string) ([]byte, error) {
	info, err := os.Lstat(path)
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, fmt.Errorf("manifest is not a regular file")
	}
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = f.Close() }()
	data, err := io.ReadAll(io.LimitReader(f, 65537))
	if err != nil {
		return nil, err
	}
	if len(data) > 65536 {
		return nil, fmt.Errorf("manifest too large")
	}
	return data, nil
}

func digest(s string) bool {
	if len(s) != 64 {
		return false
	}
	b, err := hex.DecodeString(s)
	return err == nil && hex.EncodeToString(b) == s
}

// Hash computes the SHA-256 of a regular artifact file.
func Hash(path string) (string, error) {
	info, err := os.Lstat(path)
	if err != nil {
		return "", err
	}
	if !info.Mode().IsRegular() {
		return "", fmt.Errorf("worker is not a regular file")
	}
	f, err := os.Open(path)
	if err != nil {
		return "", err
	}
	defer func() { _ = f.Close() }()
	h := sha256.New()
	if _, err := io.Copy(h, f); err != nil {
		return "", err
	}
	return hex.EncodeToString(h.Sum(nil)), nil
}
