package session

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func pendingStart(t *testing.T) event.Event {
	t.Helper()
	id := strings.Repeat("a", 32)
	path := filepath.Join(t.TempDir(), id)
	return event.Event{
		Type: event.TypeSession,
		Session: &event.Session{
			ID:  id,
			Cwd: path,
			Workspace: &event.WorkspaceIntent{
				ID:           id,
				Path:         path,
				Branch:       "ev/task/" + id,
				Alias:        "test",
				Endpoint:     "https://example.com/test",
				EndpointHash: strings.Repeat("b", 64),
				Repository:   "example.com/test",
				RequestHash:  strings.Repeat("c", 64),
				BaseRef:      "refs/heads/main",
			},
		},
	}
}

type faultFile struct {
	journalFile
	partial bool
	full    bool
	sync    bool
}

func (f *faultFile) Write(b []byte) (int, error) {
	if f.partial {
		n, err := f.journalFile.Write(b[:len(b)/2])
		return n, errors.Join(err, errors.New("injected partial write"))
	}
	n, err := f.journalFile.Write(b)
	if f.full {
		err = errors.Join(err, errors.New("injected complete write failure"))
	}
	return n, err
}

func (f *faultFile) Sync() error {
	if f.sync {
		return errors.New("injected sync failure")
	}
	return f.journalFile.Sync()
}

func TestPendingUncertainTransitions(t *testing.T) {
	for _, transition := range []string{"intent", "base", "ready"} {
		for _, fault := range []string{"partial", "full", "sync", "directory"} {
			t.Run(transition+"/"+fault, func(t *testing.T) {
				path := filepath.Join(t.TempDir(), "log")
				start := pendingStart(t)
				base := event.Event{
					Type:          event.TypeWorkspaceBase,
					WorkspaceBase: &event.WorkspaceBase{Commit: strings.Repeat("d", 40)},
				}
				w := start.Session.Workspace
				ready := event.Event{
					Type: event.TypeWorkspaceReady,
					WorkspaceReady: &event.WorkspaceReady{
						ID:     w.ID,
						Path:   w.Path,
						Branch: w.Branch,
						Commit: base.WorkspaceBase.Commit,
					},
				}
				events := []event.Event{start, base, ready}
				index := map[string]int{"intent": 0, "base": 1, "ready": 2}[transition]
				p, err := createPending(path)
				if err != nil {
					t.Fatal(err)
				}
				for _, e := range events[:index] {
					if err := p.append(e); err != nil {
						t.Fatal(err)
					}
				}
				p.journal.file = &faultFile{
					journalFile: p.journal.file,
					partial:     fault == "partial",
					full:        fault == "full",
					sync:        fault == "sync",
				}
				if fault == "directory" {
					p.syncDir = func() error { return errors.New("injected directory sync failure") }
				}
				if err := p.append(events[index]); err == nil {
					t.Fatal("fault accepted")
				}
				if p.state.LastSeq != uint64(index) {
					t.Fatal("uncertain state published")
				}
				if err := p.append(events[index]); err == nil {
					t.Fatal("poisoned journal reused")
				}
				recovered, err := recoverPending(path)
				if err != nil {
					t.Fatal(err)
				}
				defer func() { _ = recovered.close() }()
				count := index + 1
				if fault == "partial" {
					count = index
				}
				if recovered.state.LastSeq != uint64(count) {
					t.Fatalf("recovered %d want %d", recovered.state.LastSeq, count)
				}
				for _, e := range events[count:] {
					if err := recovered.append(e); err != nil {
						t.Fatal(err)
					}
				}
				if !recovered.state.Runnable() {
					t.Fatal("recovered lifecycle not ready")
				}
			})
		}
	}
}

func TestPendingGetDoesNotConstructRuntime(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	start := pendingStart(t)
	p, err := createPending(m.path(start.Session.ID))
	if err != nil {
		t.Fatal(err)
	}
	if err := p.append(start); err != nil {
		t.Fatal(err)
	}
	_ = p.close()
	if _, err := m.Get(start.Session.ID); !errors.Is(err, ErrProvisioning) {
		t.Fatalf("got %v", err)
	}
	if len(m.Loaded()) != 0 {
		t.Fatal("pending runtime constructed")
	}
	info, err := m.Describe(start.Session.ID)
	if err != nil {
		t.Fatal(err)
	}
	if info.Status != "provisioning" || info.Repo != start.Session.Workspace.Repository {
		t.Fatalf("bad summary: %+v", info)
	}
	if _, err := os.Stat(m.path(start.Session.ID)); err != nil {
		t.Fatal("pending log removed")
	}
}

func TestPendingJournalExclusiveWriter(t *testing.T) {
	path := filepath.Join(t.TempDir(), "log")
	p, err := createPending(path)
	if err != nil {
		t.Fatal(err)
	}
	start := pendingStart(t)
	if err := p.append(start); err != nil {
		t.Fatal(err)
	}
	if _, err := recoverPending(path); err == nil {
		t.Fatal("second journal writer accepted")
	}
	if err := p.close(); err != nil {
		t.Fatal(err)
	}
	recovered, err := recoverPending(path)
	if err != nil {
		t.Fatal(err)
	}
	_ = recovered.close()
}

func TestPendingRecoveryMustSyncReadablePrefix(t *testing.T) {
	for _, fault := range []string{"file", "directory"} {
		t.Run(fault, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "log")
			p, err := createPending(path)
			if err != nil {
				t.Fatal(err)
			}
			if err := p.append(pendingStart(t)); err != nil {
				t.Fatal(err)
			}
			_ = p.close()
			j, events, err := openJournal(path)
			if err != nil {
				t.Fatal(err)
			}
			if fault == "file" {
				j.file = &faultFile{journalFile: j.file, sync: true}
			}
			dirSync := func() error {
				if fault == "directory" {
					return errors.New("injected recovery directory sync")
				}
				return nil
			}
			if recovered, err := recoverJournal(
				j,
				events,
				dirSync,
			); err == nil ||
				recovered != nil {
				t.Fatal("readable unsynced prefix exposed")
			}
			recovered, err := recoverPending(path)
			if err != nil {
				t.Fatal("failed recovery retained writer", err)
			}
			_ = recovered.close()
		})
	}
}

func TestJournalRejectsSymlinkBeforeRepair(t *testing.T) {
	target := filepath.Join(t.TempDir(), "target")
	bytes := []byte("not a journal, do not truncate")
	if err := os.WriteFile(target, bytes, 0o600); err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(t.TempDir(), "log")
	if err := os.Symlink(target, link); err != nil {
		t.Fatal(err)
	}
	if _, _, err := openJournal(link); err == nil {
		t.Fatal("journal symlink accepted")
	}
	got, err := os.ReadFile(target)
	if err != nil || string(got) != string(bytes) {
		t.Fatal("symlink target modified")
	}
}
