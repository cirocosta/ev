package session

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestForkReadOnlyRetryRestart(t *testing.T) {
	dir := t.TempDir()
	m, err := NewManager(Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	source := "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
	target := "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "prefix"}},
		},
	}
	var data []byte
	for _, e := range events {
		b, _ := encode(e)
		data = append(data, b...)
	}
	data = append(data, []byte("torn")...)
	if err := os.WriteFile(m.path(source), data, 0o600); err != nil {
		t.Fatal(err)
	}
	s, err := m.Fork(context.Background(), source, target, 3)
	if err != nil {
		t.Fatal(err)
	}
	if s.Info().Status != StatusIdle || s.Info().Fork.Seq != 3 {
		t.Fatalf("info %+v", s.Info())
	}
	after, _ := os.ReadFile(m.path(source))
	if string(after) != string(data) {
		t.Fatal("source mutated")
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(m.path(source)); err != nil {
		t.Fatal(err)
	}
	m, err = NewManager(Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	forked, err := m.Fork(context.Background(), source, target, 3)
	if err != nil {
		t.Fatal(err)
	}
	model := &fake{steps: []step{say("continued")}}
	m.deps.Runtime = native(model, 100000)
	sub := subscribe(t, forked)
	sub.Replay = nil
	submit(t, forked, "a", event.Steer, "continue")
	await(t, sub, event.TypeTurnEnd)
	if request := model.request(0); request.Session != target || request.CacheKey != source {
		t.Fatalf("recovered fork request lost routing: %+v", request)
	}
	if _, err := m.Fork(context.Background(), source, target, 4); err == nil {
		t.Fatal("accepted different provenance")
	}
}

func TestForkBlobRefusesSpecialFiles(t *testing.T) {
	dir := t.TempDir()
	regular := dir + "/regular"
	if err := os.WriteFile(regular, []byte("image"), 0o600); err != nil {
		t.Fatal(err)
	}
	link := dir + "/link"
	if err := os.Symlink(regular, link); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{link, dir} {
		if _, err := readForkBlob(path); err == nil {
			t.Fatalf("accepted %s", path)
		}
	}
}

func TestForkConcurrentSameTarget(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	source := "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
	target := "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "prefix"}},
		},
	}
	var data []byte
	for _, e := range events {
		b, _ := encode(e)
		data = append(data, b...)
	}
	if err := os.WriteFile(m.path(source), data, 0o600); err != nil {
		t.Fatal(err)
	}
	results := make(chan error, 8)
	for range 8 {
		go func() { _, err := m.Fork(context.Background(), source, target, 3); results <- err }()
	}
	for range 8 {
		if err := <-results; err != nil {
			t.Fatal(err)
		}
	}
}

func TestForkHistoricalShellID(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	source := "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
	target := "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Seq:  3,
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.Tool, Text: "historical"},
				Facts:   &event.Facts{Shell: &event.ShellFacts{ID: "sh42"}},
			},
		},
	}
	var data []byte
	for _, e := range events {
		b, _ := encode(e)
		data = append(data, b...)
	}
	if err := os.WriteFile(m.path(source), data, 0o600); err != nil {
		t.Fatal(err)
	}
	s, err := m.Fork(context.Background(), source, target, 3)
	if err != nil {
		t.Fatal(err)
	}
	result, err := s.shells.Run(context.Background(), "true", s.Info().Cwd, 0)
	if err != nil {
		t.Fatal(err)
	}
	if result.ID != "sh43" {
		t.Fatalf("fresh shell aliases history: %s", result.ID)
	}
}

func TestForkReservationGetReleasesManager(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	id := event.NewID()
	a := &forkAttempt{done: make(chan struct{})}
	if err := m.reserveFork(context.Background(), a, event.NewID(), id); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Get(id); !errors.Is(err, ErrProvisioning) {
		t.Fatalf("Get: %v", err)
	}
	done := make(chan struct{})
	go func() {
		_, _ = m.Get(event.NewID())
		m.mu.Lock()
		clear(m.forking)
		clear(m.forkSources)
		close(a.done)
		m.mu.Unlock()
		_ = m.Shutdown()
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("Get retained manager lock; unrelated access and fork cleanup blocked")
	}
}

func TestForkOrphanBlobsRestart(t *testing.T) {
	dir := t.TempDir()
	m, err := NewManager(Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	source, target := event.NewID(), event.NewID()
	data := pngOf(t, 12, 10)
	a, err := describe(data)
	if err != nil {
		t.Fatal(err)
	}
	sum := sha256.Sum256(data)
	a.Ref = hex.EncodeToString(sum[:])
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Seq:  3,
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{
					Role:        llm.User,
					Text:        "image",
					Attachments: []llm.Attachment{a},
				},
			},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	if err := stageForkBlob(m.blobDir(source), a.Ref, data); err != nil {
		t.Fatal(err)
	}
	// simulate a crash after installing only part of the blob directory.
	if err := stageForkBlob(m.blobDir(target), "partial", []byte("unfinished")); err != nil {
		t.Fatal(err)
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	m, err = NewManager(Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	fork, err := m.Fork(context.Background(), source, target, 3)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := fork.Blob(a.Ref); err != nil || !bytes.Equal(got, data) {
		t.Fatalf("copied blob: %v", err)
	}
	if _, err := os.Stat(
		filepath.Join(m.blobDir(target), "partial"),
	); !errors.Is(
		err,
		os.ErrNotExist,
	) {
		t.Fatalf("orphan retained: %v", err)
	}
	if err := os.Remove(m.path(source)); err != nil {
		t.Fatal(err)
	}
	if err := os.RemoveAll(m.blobDir(source)); err != nil {
		t.Fatal(err)
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	m, err = NewManager(Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	fork, err = m.Fork(context.Background(), source, target, 3)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := fork.Blob(a.Ref); err != nil || !bytes.Equal(got, data) {
		t.Fatalf("retry blob: %v", err)
	}
}

func TestForkReclaimPreservesPublishedAndSymlinks(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	target := event.NewID()
	outside := t.TempDir()
	sentinel := filepath.Join(outside, "keep")
	if err := os.WriteFile(sentinel, []byte("keep"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, m.blobDir(target)); err != nil {
		t.Fatal(err)
	}
	if err := m.reclaimForkBlobs(target); err == nil {
		t.Fatal("accepted symlink")
	}
	if err := os.Remove(m.blobDir(target)); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(m.blobDir(target), 0o700); err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(m.blobDir(target), "link")
	if err := os.Symlink(outside, link); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(m.path(target), []byte("published"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := m.reclaimForkBlobs(target); !errors.Is(err, os.ErrExist) {
		t.Fatalf("published: %v", err)
	}
	if _, err := os.Lstat(link); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(m.path(target)); err != nil {
		t.Fatal(err)
	}
	if err := m.reclaimForkBlobs(target); err != nil {
		t.Fatal(err)
	}
	if got, err := os.ReadFile(sentinel); err != nil || string(got) != "keep" {
		t.Fatalf("followed nested symlink: %q %v", got, err)
	}
}

func TestForkManagedDeletionBindingRestart(t *testing.T) {
	m, deps, request, _ := managedManager(t)
	owner, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	source := event.NewID()
	events := []event.Event{
		{
			Seq:  1,
			Type: event.TypeSession,
			Session: &event.Session{
				ID:  source,
				Cwd: owner.Info().Cwd,
				Discovery: &event.DiscoveryContext{
					Owner:      request.ID,
					Root:       owner.Info().Cwd,
					Repository: owner.Info().Workspace.Repository,
				},
			},
		},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "prefix"}},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	target := event.NewID()
	fork, err := m.Fork(context.Background(), source, target, 3)
	if err != nil {
		t.Fatal(err)
	}
	if fork.Info().Discovery == nil || fork.Info().Discovery.Owner != request.ID ||
		fork.Info().Workspace != nil {
		t.Fatalf("binding: %+v", fork.Info())
	}
	if err := os.Remove(m.path(source)); err != nil {
		t.Fatal(err)
	}
	if err := owner.Close(""); err != nil {
		t.Fatal(err)
	}
	for _, restart := range []bool{false, true} {
		if restart {
			if err := m.Shutdown(); err != nil {
				t.Fatal(err)
			}
			m, err = NewManager(deps)
			if err != nil {
				t.Fatal(err)
			}
		}
		if err := m.Delete(
			context.Background(),
			request.ID,
			true,
			true,
		); !errors.Is(
			err,
			ErrInvalid,
		) {
			t.Fatalf("restart=%v: owner deletion: %v", restart, err)
		}
		if _, err := os.Stat(owner.Info().Cwd); err != nil {
			t.Fatal(err)
		}
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
}

func TestForkKeepsSourceUsableButNotDeletable(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	source, err := m.Create(event.NewID(), t.TempDir(), nil, event.Settings{}, nil)
	if err != nil {
		t.Fatal(err)
	}
	id := source.Info().ID
	a := &forkAttempt{done: make(chan struct{})}
	if err := m.reserveFork(context.Background(), a, id, event.NewID()); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Get(id); err != nil {
		t.Fatalf("source unusable while forked: %v", err)
	}
	m.mu.Lock()
	busy := m.busyLocked(id)
	m.mu.Unlock()
	if busy != a.done {
		t.Fatal("source deletable while a fork copies it")
	}
}

func TestForkRefusesSourceBeingDeleted(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	source := event.NewID()
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.User, Text: "hi"}},
		},
		{Seq: 4, Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: "turn", Status: event.Done}},
		{Seq: 5, Type: event.TypeDelete, Delete: &event.DeleteIntent{}},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Fork(
		context.Background(),
		source,
		event.NewID(),
		3,
	); !errors.Is(
		err,
		ErrClosed,
	) {
		t.Fatalf("fork of a source being deleted: %v", err)
	}
}

func TestNewManagerSweepsInterruptedForkStages(t *testing.T) {
	dir := t.TempDir()
	stage := filepath.Join(dir, forkStage+"123")
	if err := os.MkdirAll(filepath.Join(stage, "blobs"), 0o700); err != nil {
		t.Fatal(err)
	}
	if _, err := NewManager(Deps{Dir: dir}); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(stage); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("stage left: %v", err)
	}
}
