package workerbundle

import (
	"bytes"
	"debug/buildinfo"
	"os"
	"path/filepath"
	"testing"
)

// TestInstalledBundle checks a scratch installation when explicitly requested.
func TestInstalledBundle(t *testing.T) {
	bin := os.Getenv("EV_TEST_WORKER_BIN")
	if bin == "" {
		t.Skip("set EV_TEST_WORKER_BIN to verify a scratch installation")
	}
	// trimpath omits ldflags from build info; check the embedded ID bytes.
	cli, err := os.ReadFile(filepath.Join(bin, "ev"))
	if err != nil {
		t.Fatal(err)
	}
	entries, err := os.ReadDir(filepath.Join(bin, "ev-workers"))
	if err != nil {
		t.Fatal(err)
	}
	count := 0
	for _, entry := range entries {
		if !digest(entry.Name()) || !bytes.Contains(cli, []byte(entry.Name())) {
			continue
		}
		count++
		for _, target := range [][2]string{{"linux", "amd64"}, {"linux", "arm64"}, {"darwin", "amd64"}, {"darwin", "arm64"}} {
			t.Run(entry.Name()+"/"+target[0]+"-"+target[1], func(t *testing.T) {
				a, err := OpenAt(bin, entry.Name(), target[0], target[1])
				if err != nil {
					t.Fatal(err)
				}
				info, err := os.Stat(a.Path)
				if err != nil {
					t.Fatal(err)
				}
				if info.Mode().Perm()&0o111 == 0 {
					t.Fatal("artifact is not executable")
				}
				checkPortableBuild(t, a.Path, target[1])
			})
		}
	}
	if count == 0 {
		t.Fatal("no installed bundles")
	}
}

func checkPortableBuild(t *testing.T, path, arch string) {
	t.Helper()
	info, err := buildinfo.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	settings := make(map[string]string)
	for _, setting := range info.Settings {
		settings[setting.Key] = setting.Value
	}
	key, want := "GOAMD64", "v1"
	if arch == "arm64" {
		key, want = "GOARM64", "v8.0"
	}
	if settings[key] != want || settings["CGO_ENABLED"] != "0" {
		t.Fatalf(
			"nonportable build: %s=%s CGO_ENABLED=%s",
			key,
			settings[key],
			settings["CGO_ENABLED"],
		)
	}
}
