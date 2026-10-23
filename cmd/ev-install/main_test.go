package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

func TestBuildEnvOverridesTarget(t *testing.T) {
	t.Setenv("GOOS", "invalid")
	t.Setenv("GOARCH", "invalid")
	t.Setenv("CGO_ENABLED", "1")
	t.Setenv("GOAMD64", "v4")
	t.Setenv("GOARM64", "v9.0")
	t.Setenv("EV_INSTALL_TEST_PRESERVE", "yes")
	env := buildEnv("linux", "arm64")
	for key, want := range map[string]string{"GOOS": "linux", "GOARCH": "arm64", "CGO_ENABLED": "0", "GOAMD64": "v1", "GOARM64": "v8.0", "EV_INSTALL_TEST_PRESERVE": "yes"} {
		count := 0
		for _, entry := range env {
			k, value, _ := strings.Cut(entry, "=")
			if k != key {
				continue
			}
			count++
			if value != want {
				t.Fatalf("%s=%s, want %s", key, value, want)
			}
		}
		if count != 1 {
			t.Fatalf("%s occurs %d times", key, count)
		}
	}
}

func TestMakeInstallRunsHostLauncher(t *testing.T) {
	bin := t.TempDir()
	stub := `#!/bin/sh
case "$*" in
  'env GOHOSTOS') echo '` + runtime.GOOS + `' ;;
  'env GOHOSTARCH') echo '` + runtime.GOARCH + `' ;;
  'run ./cmd/ev-install -version test')
    [ "$GOOS" = '` + runtime.GOOS + `' ] && [ "$GOARCH" = '` + runtime.GOARCH + `' ] ;;
  *) echo "unexpected go invocation: $*" >&2; exit 1 ;;
esac
`
	if err := os.WriteFile(filepath.Join(bin, "go"), []byte(stub), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("GOOS", "foreign")
	t.Setenv("GOARCH", "foreign")
	cmd := exec.Command("make", "install", "INSTALL_VIEW=", "INSTALL_VALIDATE=", "VERSION=test")
	cmd.Dir = "../.."
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("host launcher failed: %v\n%s", err, out)
	}
}

func TestBuildEnvOverridesPersistedTuning(t *testing.T) {
	config := filepath.Join(t.TempDir(), "goenv")
	if err := os.WriteFile(
		config,
		[]byte("GOAMD64=v4\nGOARM64=v9.0\nCGO_ENABLED=1\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	t.Setenv("GOENV", config)
	for _, arch := range []string{"amd64", "arm64"} {
		t.Run(arch, func(t *testing.T) {
			cmd := exec.Command("go", "env", "GOAMD64", "GOARM64", "CGO_ENABLED")
			cmd.Env = buildEnv("linux", arch)
			out, err := cmd.CombinedOutput()
			if err != nil {
				t.Fatalf("go env: %v: %s", err, out)
			}
			want := "v1\nv8.0\n0\n"
			if string(out) != want {
				t.Fatalf("go env = %q, want %q", out, want)
			}
		})
	}
}
