package cluster

import (
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

func assetTestContent(data []byte) imageContent {
	return imageContent{SHA256: fmt.Sprintf("%x", sha256.Sum256(data)), Bytes: int64(len(data))}
}

func newTestAssets(t *testing.T) (*imageAssets, string) {
	t.Helper()
	dir := t.TempDir()
	if err := os.Chmod(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	cache, err := openImageAssets(dir)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = cache.Close() })
	return cache, dir
}

func assetTestSource(t *testing.T, data []byte) *os.File {
	t.Helper()
	file, err := os.CreateTemp(t.TempDir(), "source")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = file.Close() })
	if _, err := file.Write(data); err != nil {
		t.Fatal(err)
	}
	return file
}

func assertAssetBytes(t *testing.T, file *os.File, want []byte) {
	t.Helper()
	defer func() { _ = file.Close() }()
	got, err := io.ReadAll(file)
	if err != nil || !bytes.Equal(got, want) {
		t.Fatalf("bytes = %q, %v; want %q", got, err, want)
	}
	if _, err := file.Write([]byte("mutate")); err == nil {
		t.Fatal("returned descriptor is writable")
	}
}

func TestImageAssetsImportRetainsVerifiedHandle(t *testing.T) {
	cache, dir := newTestAssets(t)
	data := []byte("exact executing build")
	content := assetTestContent(data)
	source := assetTestSource(t, data)
	file, err := cache.Import(t.Context(), content, source)
	if err != nil {
		t.Fatal(err)
	}
	offset, err := source.Seek(0, io.SeekCurrent)
	if err != nil || offset != int64(len(data)) {
		t.Fatalf("source offset changed: %d, %v", offset, err)
	}
	if err := os.Rename(
		filepath.Join(dir, content.SHA256),
		filepath.Join(dir, "retained"),
	); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(dir, content.SHA256),
		[]byte("replacement"),
		0o500,
	); err != nil {
		t.Fatal(err)
	}
	assertAssetBytes(t, file, data)
	if _, err := cache.Open(t.Context(), content); err == nil {
		t.Fatal("accepted replacement bytes")
	}
}

func TestImageAssetsCorruptionIsNeverReplaced(t *testing.T) {
	cache, dir := newTestAssets(t)
	content := assetTestContent([]byte("verified"))
	path := filepath.Join(dir, content.SHA256)
	if err := os.WriteFile(path, []byte("tampered"), 0o500); err != nil {
		t.Fatal(err)
	}
	before, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := cache.Import(
		t.Context(),
		content,
		assetTestSource(t, []byte("verified")),
	); err == nil {
		t.Fatal("repaired corrupt published bytes")
	}
	after, _ := os.Stat(path)
	got, _ := os.ReadFile(path)
	if !os.SameFile(before, after) || string(got) != "tampered" {
		t.Fatal("published corrupt inode was replaced")
	}
}

func TestImageAssetsRejectUnsafeFiles(t *testing.T) {
	for _, kind := range []string{"symlink", "fifo", "directory", "public", "writable", "hardlink"} {
		t.Run(kind, func(t *testing.T) {
			cache, dir := newTestAssets(t)
			data := []byte("safe")
			content := assetTestContent(data)
			path := filepath.Join(dir, content.SHA256)
			createUnsafeAsset(t, path, kind, data)
			ctx, cancel := context.WithTimeout(t.Context(), time.Second)
			defer cancel()
			if file, err := cache.Open(ctx, content); err == nil {
				_ = file.Close()
				t.Fatal("accepted unsafe file")
			}
		})
	}
}

func createUnsafeAsset(t *testing.T, path, kind string, data []byte) {
	t.Helper()
	var err error
	switch kind {
	case "symlink":
		err = os.Symlink(assetTestSource(t, data).Name(), path)
	case "fifo":
		err = unix.Mkfifo(path, 0o600)
	case "directory":
		err = os.Mkdir(path, 0o700)
	case "public":
		err = os.WriteFile(path, data, 0o544)
	case "writable":
		err = os.WriteFile(path, data, 0o700)
	case "hardlink":
		err = os.Link(assetTestSource(t, data).Name(), path)
	}
	if err != nil {
		t.Fatal(err)
	}
}

func TestImageAssetsRejectUnsafeDirectory(t *testing.T) {
	dir := t.TempDir()
	if err := os.Chmod(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := openImageAssets(dir); err == nil {
		t.Fatal("accepted public directory")
	}
	link := filepath.Join(t.TempDir(), "link")
	if err := os.Symlink(dir, link); err != nil {
		t.Fatal(err)
	}
	if _, err := openImageAssets(link); err == nil {
		t.Fatal("followed asset directory symlink")
	}
}

func TestImageAssetsDirectoryHandlePinsOperations(t *testing.T) {
	cache, dir := newTestAssets(t)
	moved := dir + "-moved"
	if err := os.Rename(dir, moved); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(moved) })
	if err := os.Mkdir(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	data := []byte("pinned parent")
	content := assetTestContent(data)
	file, err := cache.Import(t.Context(), content, assetTestSource(t, data))
	if err != nil {
		t.Fatal(err)
	}
	assertAssetBytes(t, file, data)
	if _, err := os.Stat(filepath.Join(moved, content.SHA256)); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(dir, content.SHA256)); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("asset escaped pinned directory")
	}
}

func TestImageAssetsLockCancellationAndSafety(t *testing.T) {
	cache, dir := newTestAssets(t)
	content := assetTestContent([]byte("data"))
	lock, err := cache.lock(t.Context(), content.SHA256)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	_, err = cache.Import(ctx, content, assetTestSource(t, []byte("data")))
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("lock wait: %v", err)
	}
	_ = lock.Close()
	path := filepath.Join(dir, ".lock-"+content.SHA256)
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if err := unix.Mkfifo(path, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := cache.Import(
		t.Context(),
		content,
		assetTestSource(t, []byte("data")),
	); err == nil {
		t.Fatal("accepted unsafe lock file")
	}
}

func assetTestServer(t *testing.T, cache *imageAssets, handler http.HandlerFunc) *httptest.Server {
	t.Helper()
	server := httptest.NewTLSServer(handler)
	t.Cleanup(server.Close)
	cache.client.Transport = server.Client().Transport
	return server
}

func TestImageAssetsDownloadBoundsAndCleanup(t *testing.T) {
	for _, body := range []string{"short", "verified bytesEXTRA", "tampered bytes"} {
		t.Run(body, func(t *testing.T) {
			cache, dir := newTestAssets(t)
			content := assetTestContent([]byte("verified bytes"))
			server := assetTestServer(t, cache, func(w http.ResponseWriter, _ *http.Request) {
				w.(http.Flusher).Flush() // chunked response tests the streaming bound.
				_, _ = io.WriteString(w, body)
			})
			if _, err := cache.Download(t.Context(), content, server.URL); err == nil {
				t.Fatal("accepted incorrect response bytes")
			}
			assertNoAssetStage(t, dir, content)
		})
	}
}

func assertNoAssetStage(t *testing.T, dir string, content imageContent) {
	t.Helper()
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if entry.Name() == content.SHA256 || strings.HasPrefix(entry.Name(), ".asset-") {
			t.Fatalf("failed preparation left %s", entry.Name())
		}
	}
}

func TestImageAssetsHTTPSAndCancellation(t *testing.T) {
	cache, dir := newTestAssets(t)
	content := assetTestContent([]byte("verified"))
	server := assetTestServer(t, cache, func(w http.ResponseWriter, r *http.Request) {
		w.(http.Flusher).Flush()
		<-r.Context().Done()
	})
	ctx, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	if _, err := cache.Download(
		ctx,
		content,
		server.URL+"/secret",
	); !errors.Is(
		err,
		context.DeadlineExceeded,
	) {
		t.Fatalf("download cancellation: %v", err)
	} else if strings.Contains(
		err.Error(),
		"secret",
	) {
		t.Fatal("download error exposed source")
	}
	assertNoAssetStage(t, dir, content)
	for _, source := range []string{"http://example.com/a", "https://secret@example.com/a", "https://example.com/a#fragment"} {
		if _, err := cache.Download(t.Context(), content, source); err == nil {
			t.Fatalf("accepted invalid source %q", source)
		}
	}
}

func TestImageAssetsRedirectPolicy(t *testing.T) {
	original, _ := http.NewRequest(http.MethodGet, "https://github.com/org/repo/releases/file", nil)
	for _, item := range []struct {
		target string
		allow  bool
	}{
		{"https://github.com/new", true},
		{"https://release-assets.githubusercontent.com/blob?signature=secret", true},
		{"http://github.com/file", false},
		{"https://evil.example/file", false},
		{"https://user:secret@github.com/file", false},
	} {
		target, _ := url.Parse(item.target)
		err := assetRedirect(&http.Request{URL: target}, []*http.Request{original})
		if (err == nil) != item.allow {
			t.Fatalf("redirect %s: %v", item.target, err)
		}
	}
}

func TestImageAssetsDownloadSingleflightAcrossProcesses(t *testing.T) {
	cache, dir := newTestAssets(t)
	data := []byte("one verified download across processes")
	var requests atomic.Int32
	release := make(chan struct{})
	releaseDownload := sync.OnceFunc(func() { close(release) })
	defer releaseDownload()
	started := make(chan struct{}, 2)
	server := assetTestServer(t, cache, func(w http.ResponseWriter, _ *http.Request) {
		requests.Add(1)
		started <- struct{}{}
		<-release
		_, _ = w.Write(data)
	})
	certificate := filepath.Join(t.TempDir(), "ca.pem")
	if err := os.WriteFile(
		certificate,
		pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: server.Certificate().Raw}),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	first, output1 := startAssetProcess(t, dir, server.URL, certificate, "")
	select {
	case <-started:
	case <-time.After(5 * time.Second):
		releaseDownload()
		t.Fatal("first process did not reach download")
	}
	marker := filepath.Join(t.TempDir(), "lock-observed")
	second, output2 := startAssetProcess(t, dir, server.URL, certificate, marker)
	observed := waitAssetMarker(marker)
	releaseDownload()
	if err := first.Wait(); err != nil {
		t.Fatalf("first process: %v: %s", err, output1.String())
	}
	if err := second.Wait(); err != nil {
		t.Fatalf("second process: %v: %s", err, output2.String())
	}
	if !observed {
		t.Fatal("second process did not observe the held lock")
	}
	if requests.Load() != 1 {
		t.Fatalf("downloads = %d; want 1", requests.Load())
	}
	file, err := cache.Open(t.Context(), assetTestContent(data))
	if err != nil {
		t.Fatal(err)
	}
	assertAssetBytes(t, file, data)
}

func startAssetProcess(
	t *testing.T,
	dir, source, certificate, marker string,
) (*exec.Cmd, *bytes.Buffer) {
	t.Helper()
	command := exec.CommandContext(
		t.Context(),
		os.Args[0],
		"-test.run=^TestImageAssetsProcessHelper$",
	)
	command.Env = append(
		os.Environ(),
		"EV_TEST_ASSET_DIR="+dir,
		"EV_TEST_ASSET_URL="+source,
		"EV_TEST_ASSET_CA="+certificate,
		"EV_TEST_ASSET_EXPECT_LOCK="+marker,
	)
	output := new(bytes.Buffer)
	command.Stdout, command.Stderr = output, output
	if err := command.Start(); err != nil {
		t.Fatal(err)
	}
	return command, output
}

func waitAssetMarker(path string) bool {
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		if _, err := os.Stat(path); err == nil {
			return true
		}
		time.Sleep(10 * time.Millisecond)
	}
	return false
}

func TestImageAssetsProcessHelper(t *testing.T) {
	dir := os.Getenv("EV_TEST_ASSET_DIR")
	if dir == "" {
		return
	}
	cache, err := openImageAssets(dir)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = cache.Close() }()
	pemData, err := os.ReadFile(os.Getenv("EV_TEST_ASSET_CA"))
	if err != nil {
		t.Fatal(err)
	}
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(pemData) {
		t.Fatal("test certificate missing")
	}
	cache.client.Transport = &http.Transport{
		TLSClientConfig: &tls.Config{RootCAs: roots, MinVersion: tls.VersionTLS12},
	}
	data := []byte("one verified download across processes")
	if marker := os.Getenv("EV_TEST_ASSET_EXPECT_LOCK"); marker != "" {
		observeAssetHeldLock(t, cache, assetTestContent(data), marker)
	}
	file, err := cache.Download(t.Context(), assetTestContent(data), os.Getenv("EV_TEST_ASSET_URL"))
	if err != nil {
		t.Fatal(err)
	}
	assertAssetBytes(t, file, data)
}

func TestImageAssetsRejectInvalidContentBeforeEffects(t *testing.T) {
	for _, content := range []imageContent{
		{SHA256: "../outside", Bytes: 1},
		{SHA256: strings.Repeat("A", 64), Bytes: 1},
		{SHA256: strings.Repeat("a", 64), Bytes: 0},
		{SHA256: strings.Repeat("a", 64), Bytes: 64<<30 + 1},
	} {
		cache, dir := newTestAssets(t)
		if _, err := cache.Open(t.Context(), content); err == nil {
			t.Fatal("opened invalid content")
		}
		if _, err := cache.Import(t.Context(), content, nil); err == nil {
			t.Fatal("imported invalid content")
		}
		entries, err := os.ReadDir(dir)
		if err != nil || len(entries) != 0 {
			t.Fatalf("invalid contract created files: %v, %v", entries, err)
		}
	}
}

func TestImageAssetsPublicationNeverOverwritesExistingWinner(t *testing.T) {
	cache, dir := newTestAssets(t)
	data := []byte("prepared")
	content := assetTestContent(data)
	path := filepath.Join(dir, content.SHA256)
	_, err := cache.prepare(t.Context(), content, func(target *os.File) error {
		if err := copyAsset(t.Context(), target, bytes.NewReader(data), content); err != nil {
			return err
		}
		// model a writer outside the cooperative lock, publishing first.
		return os.WriteFile(path, []byte("corrupt!"), 0o500)
	})
	if err == nil {
		t.Fatal("accepted corrupt competing publication")
	}
	got, err := os.ReadFile(path)
	if err != nil || string(got) != "corrupt!" {
		t.Fatalf("competing inode overwritten: %q, %v", got, err)
	}
	entries, _ := os.ReadDir(dir)
	for _, entry := range entries {
		if strings.HasPrefix(entry.Name(), ".asset-") {
			t.Fatal("publication conflict left a stage")
		}
	}
}

func TestImageAssetsValidHitAvoidsNetworkAndRemainsExecutable(t *testing.T) {
	cache, _ := newTestAssets(t)
	data := []byte("cached")
	content := assetTestContent(data)
	file, err := cache.Import(t.Context(), content, assetTestSource(t, data))
	if err != nil {
		t.Fatal(err)
	}
	info, err := file.Stat()
	if err != nil || info.Mode().Perm() != 0o500 {
		t.Fatalf("published mode: %v, %v", info, err)
	}
	_ = file.Close()
	server := assetTestServer(t, cache, func(http.ResponseWriter, *http.Request) {
		t.Error("valid cache hit attempted network download")
	})
	file, err = cache.Download(t.Context(), content, server.URL)
	if err != nil {
		t.Fatal(err)
	}
	assertAssetBytes(t, file, data)
}

func observeAssetHeldLock(t *testing.T, cache *imageAssets, content imageContent, marker string) {
	t.Helper()
	file, err := cache.open(".lock-"+content.SHA256, unix.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = file.Close() }()
	if err := unix.Flock(
		int(file.Fd()),
		unix.LOCK_EX|unix.LOCK_NB,
	); !errors.Is(
		err,
		unix.EWOULDBLOCK,
	) {
		t.Fatalf("expected another process to hold lock, got %v", err)
	}
	if err := os.WriteFile(marker, []byte("observed"), 0o600); err != nil {
		t.Fatal(err)
	}
}

func TestImageAssetsPublicationPreservesValidWinner(t *testing.T) {
	cache, dir := newTestAssets(t)
	data := []byte("prepared")
	content := assetTestContent(data)
	path := filepath.Join(dir, content.SHA256)
	var winner os.FileInfo
	file, err := cache.prepare(t.Context(), content, func(target *os.File) error {
		if err := copyAsset(t.Context(), target, bytes.NewReader(data), content); err != nil {
			return err
		}
		if err := os.WriteFile(path, data, 0o500); err != nil {
			return err
		}
		var err error
		winner, err = os.Stat(path)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	actual, err := file.Stat()
	if err != nil || !os.SameFile(winner, actual) {
		t.Fatalf("winner replaced: %v", err)
	}
	assertAssetBytes(t, file, data)
	entries, _ := os.ReadDir(dir)
	for _, entry := range entries {
		if strings.HasPrefix(entry.Name(), ".asset-") {
			t.Fatal("publication left stage")
		}
	}
}

type assetFailingWriter struct{ err error }

func (w assetFailingWriter) Write([]byte) (int, error) { return 0, w.err }

func TestImageAssetsCopyPreservesDiskFailure(t *testing.T) {
	data := []byte("pinned")
	err := copyAsset(
		t.Context(),
		assetFailingWriter{unix.ENOSPC},
		bytes.NewReader(data),
		assetTestContent(data),
	)
	if !errors.Is(err, unix.ENOSPC) {
		t.Fatalf("lost actionable disk failure: %v", err)
	}
}
