package cli

import (
	"bytes"
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func TestViewDirectoryRejectsUnrelatedCreateResponse(t *testing.T) {
	for _, wrong := range []string{"id", "cwd"} {
		t.Run(wrong, func(t *testing.T) {
			other := t.TempDir()
			a, output := viewApp(t, func(w http.ResponseWriter, r *http.Request) {
				var request server.CreateRequest
				if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
					t.Error(err)
				}
				info := session.Info{ID: request.ID, Cwd: request.Cwd}
				if wrong == "id" {
					info.ID = parentID
				} else {
					info.Cwd = other
				}
				_ = json.NewEncoder(w).Encode(info)
			})
			if err := a.view(
				t.Context(),
				[]string{t.TempDir()},
			); err == nil ||
				!strings.Contains(err.Error(), "could not confirm session") {
				t.Fatalf("unrelated response: %v", err)
			}
			if _, err := os.Stat(output); !os.IsNotExist(err) {
				t.Fatal("unrelated session opened")
			}
		})
	}
}

func TestViewDirectoryViewerExitLeavesRecoveryID(t *testing.T) {
	a, _ := viewApp(t, func(w http.ResponseWriter, r *http.Request) {
		var request server.CreateRequest
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Error(err)
		}
		_ = json.NewEncoder(w).Encode(session.Info{ID: request.ID, Cwd: request.Cwd})
	})
	bin := t.TempDir()
	if err := os.WriteFile(
		filepath.Join(bin, viewerName),
		[]byte("#!/bin/sh\nexit 1\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin)
	var out bytes.Buffer
	a.io.Out = &out
	cwd := t.TempDir()
	if err := a.view(t.Context(), []string{cwd}); err != nil {
		t.Fatal(err)
	}
	if got := out.String(); !strings.Contains(got, "ev session ") || !strings.Contains(got, cwd) {
		t.Fatalf("no recovery details before detaching: %q", got)
	}
}
