// Command ev-install builds and publishes an immutable local worker bundle.
package main

import (
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/cirocosta/ev/internal/workerbundle"
)

func main() {
	version := flag.String("version", "dev", "version embedded in executables")
	flag.Parse()
	if err := install(*version); err != nil {
		fmt.Fprintln(os.Stderr, "ev-install:", err)
		os.Exit(1)
	}
}

func install(version string) error {
	bin, err := binDir()
	if err != nil {
		return err
	}
	root := filepath.Join(bin, "ev-workers")
	if err := os.MkdirAll(root, 0o755); err != nil {
		return err
	}
	stage, err := os.MkdirTemp(root, ".stage-")
	if err != nil {
		return err
	}
	defer func() { _ = os.RemoveAll(stage) }()
	id, err := workers(stage, version)
	if err != nil {
		return err
	}
	native := filepath.Join(stage, "ev-local")
	if err := build(native, version, id, runtime.GOOS, runtime.GOARCH); err != nil {
		return err
	}
	// publish the complete bundle before changing the executable a new daemon uses.
	dest := filepath.Join(root, id)
	if _, err := os.Lstat(dest); !os.IsNotExist(err) {
		return fmt.Errorf("bundle destination already exists or is inaccessible: %s", dest)
	}
	if err := os.Rename(stage, dest); err != nil {
		return err
	}
	if err := os.Rename(filepath.Join(dest, "ev-local"), filepath.Join(bin, "ev")); err != nil {
		return err
	}
	fmt.Printf("installed %s (worker bundle %s)\n", filepath.Join(bin, "ev"), id)
	return nil
}

func workers(dir, version string) (string, error) {
	nonce := make([]byte, 32)
	if _, err := rand.Read(nonce); err != nil {
		return "", err
	}
	manifest := workerbundle.Manifest{
		Nonce:   hex.EncodeToString(nonce),
		Targets: make(map[string]string),
	}
	for _, target := range []string{"linux-amd64", "linux-arm64", "darwin-amd64", "darwin-arm64"} {
		parts := strings.Split(target, "-")
		path := filepath.Join(dir, target, "ev")
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			return "", err
		}
		if err := build(path, version, "", parts[0], parts[1]); err != nil {
			return "", err
		}
		hash, err := workerbundle.Hash(path)
		if err != nil {
			return "", err
		}
		manifest.Targets[target] = hash
	}
	data, err := json.Marshal(manifest)
	if err != nil {
		return "", err
	}
	if err := os.WriteFile(filepath.Join(dir, "manifest.json"), data, 0o444); err != nil {
		return "", err
	}
	return fmt.Sprintf("%x", sha256.Sum256(data)), nil
}

func build(path, version, id, goos, goarch string) error {
	fmt.Printf("building %s/%s\n", goos, goarch)
	cmd := exec.Command(
		"go",
		"build",
		"-trimpath",
		"-ldflags",
		"-X main.version="+version+" -X main.workerBundleID="+id,
		"-o",
		path,
		"./cmd/ev",
	)
	cmd.Env = buildEnv(goos, goarch)
	cmd.Stdout, cmd.Stderr = os.Stdout, os.Stderr
	return cmd.Run()
}

func buildEnv(goos, goarch string) []string {
	env := make([]string, 0, len(os.Environ())+5)
	for _, entry := range os.Environ() {
		key, _, _ := strings.Cut(entry, "=")
		if key != "GOOS" && key != "GOARCH" && key != "CGO_ENABLED" && key != "GOAMD64" &&
			key != "GOARM64" {
			env = append(env, entry)
		}
	}
	// explicit baselines also override tuning saved with go env -w.
	return append(
		env,
		"GOOS="+goos,
		"GOARCH="+goarch,
		"CGO_ENABLED=0",
		"GOAMD64=v1",
		"GOARM64=v8.0",
	)
}

func binDir() (string, error) {
	cmd := exec.Command("go", "env", "GOBIN")
	data, err := cmd.Output()
	if err != nil {
		return "", err
	}
	if bin := strings.TrimSpace(string(data)); bin != "" {
		return bin, nil
	}
	data, err = exec.Command("go", "env", "GOPATH").Output()
	if err != nil {
		return "", err
	}
	return filepath.Join(filepath.SplitList(strings.TrimSpace(string(data)))[0], "bin"), nil
}
