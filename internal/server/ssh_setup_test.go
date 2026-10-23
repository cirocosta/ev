package server

import (
	"context"
	"crypto/sha256"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestSSHUploadCancellationCleansOnlyOwnedTemp(t *testing.T) {
	home := t.TempDir()
	bin := t.TempDir()
	// execute the real remote command locally, with a blocked upload reader.
	for name, script := range map[string]string{
		"ssh": "#!/bin/sh\nfor arg do command=$arg; done\nexec sh -c \"$command\"\n",
		"cat": "#!/bin/sh\n: > \"$HOME/reader-started\"\nsleep 20\n",
	} {
		if err := os.WriteFile(filepath.Join(bin, name), []byte(script), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("HOME", home)
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	digest := fmt.Sprintf("%x", sha256.Sum256([]byte("payload")))
	root := filepath.Join(home, ".local/share/ev/ssh/bin", digest)
	if err := os.MkdirAll(root, 0o700); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"ev", "upload.unrelated"} {
		if err := os.WriteFile(filepath.Join(root, name), []byte("keep"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan struct{})
	var uploadErr error
	go func() {
		defer close(done)
		_, uploadErr = uploadSSH(
			ctx,
			sshRequest{Host: "fixture"},
			strings.NewReader("payload"),
			digest,
		)
	}()
	defer func() { cancel(); <-done }()
	waitSSH(t, func() bool {
		_, err := os.Stat(filepath.Join(home, "reader-started"))
		return err == nil
	})
	cancel()
	<-done
	if uploadErr == nil {
		t.Fatal("upload succeeded")
	}
	entries, err := os.ReadDir(root)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 2 {
		t.Fatalf("left upload files: %v", entries)
	}
	for _, name := range []string{"ev", "upload.unrelated"} {
		content, err := os.ReadFile(filepath.Join(root, name))
		if err != nil || string(content) != "keep" {
			t.Fatalf("changed %s: %q, %v", name, content, err)
		}
	}
}

func TestSSHUploadNoClobber(t *testing.T) {
	home := t.TempDir()
	digest := strings.Repeat("a", 64)
	token := strings.Repeat("b", 64)
	root := filepath.Join(home, ".local/share/ev/ssh/bin", digest)
	if err := os.MkdirAll(root, 0o700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(root, "upload."+token)
	if err := os.WriteFile(path, []byte("keep"), 0o600); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("sh", "-c", sshInstallScript, "sh", digest, token)
	cmd.Env = append(os.Environ(), "HOME="+home)
	if err := cmd.Run(); err == nil {
		t.Fatal("accepted existing temporary file")
	}
	content, err := os.ReadFile(path)
	if err != nil || string(content) != "keep" {
		t.Fatalf("changed existing upload: %q, %v", content, err)
	}
}
