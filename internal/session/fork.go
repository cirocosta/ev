package session

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"syscall"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// forkStage prefixes the directories a fork stages in; NewManager removes
// those an interrupted server left.
const forkStage = ".fork-"

type forkAttempt struct {
	done   chan struct{}
	cancel context.CancelFunc
}

// Fork creates an independent idle conversation through the exact source message.
func (m *Manager) Fork(
	ctx context.Context,
	sourceID, targetID string,
	seq uint64,
) (*Session, error) {
	if !validForkRequest(sourceID, targetID, seq) {
		return nil, invalid{errors.New("invalid fork source, target or sequence")}
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	a := &forkAttempt{done: make(chan struct{}), cancel: cancel}
	if err := m.reserveFork(ctx, a, sourceID, targetID); err != nil {
		return nil, err
	}
	defer func() {
		m.mu.Lock()
		delete(m.forking, targetID)
		delete(m.forkSources, sourceID)
		close(a.done)
		m.mu.Unlock()
	}()
	existing, found, err := m.existingFork(sourceID, targetID, seq)
	if found || err != nil {
		return existing, err
	}
	events, err := m.prepareFork(sourceID, targetID, seq)
	if err != nil {
		return nil, err
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if err := m.publishFork(ctx, sourceID, targetID, events); err != nil {
		return nil, err
	}
	return m.forkLoad(targetID)
}

// reserveFork hides the target until it is published and keeps the source
// from deletion meanwhile; the source itself stays in use.
func (m *Manager) reserveFork(ctx context.Context, a *forkAttempt, source, target string) error {
	for {
		m.mu.Lock()
		if m.closed {
			m.mu.Unlock()
			return ErrClosed
		}
		wait := m.forkWaitLocked(source, target)
		if wait == nil {
			m.forking[target] = a
			m.forkSources[source] = a
			m.mu.Unlock()
			return nil
		}
		m.mu.Unlock()
		if err := waitFor(ctx, wait); err != nil {
			return err
		}
	}
}

func (m *Manager) forkCapture(id string) ([]event.Event, error) {
	m.mu.Lock()
	s := m.sessions[id]
	m.mu.Unlock()
	if s != nil {
		s.mu.Lock()
		defer s.mu.Unlock()
		if s.broken != nil {
			return nil, s.broken
		}
		return slices.Clone(s.events), nil
	}
	f, err := os.OpenFile(m.path(id), os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return nil, err
	}
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() > maxLogBytes+endingHeadroom {
		return nil, errors.New("source log must be a bounded regular file")
	}
	events, _, err := readEvents(io.LimitReader(f, maxLogBytes+endingHeadroom+1))
	return events, err
}

// forkLoad bypasses only our reservation; normal managed recovery keeps its gate.
func (m *Manager) forkLoad(id string) (*Session, error) {
	m.mu.Lock()
	s := m.sessions[id]
	m.mu.Unlock()
	if s != nil {
		return s, nil
	}
	managed, err := m.isManaged(id)
	if err != nil {
		return nil, err
	}
	if managed {
		return m.resumeManagedFork(id, true)
	}
	s, err = m.load(id)
	if err != nil {
		return nil, err
	}
	m.mu.Lock()
	m.sessions[id] = s
	m.mu.Unlock()
	m.deps.touch()
	return s, nil
}

func (m *Manager) publishFork(
	ctx context.Context,
	source, target string,
	events []event.Event,
) error {
	dir, err := os.MkdirTemp(m.deps.Dir, forkStage)
	if err != nil {
		return err
	}
	defer func() { _ = os.RemoveAll(dir) }()
	if err := m.copyForkBlobs(ctx, source, dir, events); err != nil {
		return err
	}
	staged := filepath.Join(dir, "log")
	if err := writeForkLog(staged, events); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	published := false
	createdBlobs := false
	defer func() {
		if createdBlobs && !published {
			_ = os.RemoveAll(m.blobDir(target))
		}
	}()
	if err := m.reclaimForkBlobs(target); err != nil {
		return err
	}
	createdBlobs, err = installForkBlobs(filepath.Join(dir, "blobs"), m.blobDir(target))
	if err != nil {
		return err
	}
	if err := os.Link(staged, m.path(target)); err != nil {
		return err
	}
	published = true
	m.deps.touch()
	return syncDirectory(m.deps.Dir)
}

func writeForkLog(path string, events []event.Event) error {
	j, err := createJournal(path)
	if err != nil {
		return err
	}
	for _, e := range events {
		if err := writeForkEvent(j, e); err != nil {
			_ = j.close()
			return err
		}
	}
	return j.close()
}

func writeForkEvent(j *journal, e event.Event) error {
	data, err := encode(e)
	if err != nil {
		return err
	}
	if err := j.fits(len(data), maxLogBytes); err != nil {
		return err
	}
	return j.write(data, false)
}

func installForkBlobs(stage, target string) (bool, error) {
	entries, err := os.ReadDir(stage)
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if err := os.Mkdir(target, 0o700); err != nil {
		return false, err
	}
	for _, entry := range entries {
		if err := os.Link(
			filepath.Join(stage, entry.Name()),
			filepath.Join(target, entry.Name()),
		); err != nil {
			return true, err
		}
	}
	return true, syncDirectory(target)
}

func (m *Manager) copyForkBlobs(
	ctx context.Context,
	source, dir string,
	events []event.Event,
) error {
	refs := forkAttachments(events)
	var total int64
	for _, a := range refs {
		if err := ctx.Err(); err != nil {
			return err
		}
		data, err := m.validatedForkBlob(source, a)
		if err != nil {
			return err
		}
		total += int64(len(data))
		if total > maxBlobs {
			return ErrBlobsFull
		}
		if err := stageForkBlob(filepath.Join(dir, "blobs"), a.Ref, data); err != nil {
			return err
		}
	}
	return nil
}

func forkAttachments(events []event.Event) map[string]llm.Attachment {
	refs := map[string]llm.Attachment{}
	for _, e := range events {
		for _, a := range eventAttachments(e) {
			refs[a.Ref] = a
		}
	}
	return refs
}

func (m *Manager) validatedForkBlob(source string, a llm.Attachment) ([]byte, error) {
	if !validRef(a.Ref) {
		return nil, fmt.Errorf("invalid attachment reference")
	}
	data, err := readForkBlob(filepath.Join(m.blobDir(source), a.Ref))
	if errors.Is(err, os.ErrNotExist) {
		// not os.ErrNotExist, which the server reports as a missing source.
		return nil, fmt.Errorf(
			"the source lost attachment %s; fork from an earlier message",
			a.Ref[:12],
		)
	}
	if err != nil {
		return nil, err
	}
	// the content address proves the bytes; metadata was checked on upload.
	sum := sha256.Sum256(data)
	if hex.EncodeToString(sum[:]) != a.Ref {
		return nil, errors.New("attachment hash mismatch")
	}
	return data, nil
}

func stageForkBlob(dir, ref string, data []byte) error {
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	f, err := os.OpenFile(filepath.Join(dir, ref), os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	_, err = f.Write(data)
	return errors.Join(err, f.Sync(), f.Close())
}

func readForkBlob(path string) ([]byte, error) {
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return nil, err
	}
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() > MaxBlob {
		return nil, errors.New("attachment must be a bounded regular file")
	}
	data, err := io.ReadAll(io.LimitReader(f, MaxBlob+1))
	if len(data) > MaxBlob {
		return nil, errors.New("attachment too large")
	}
	return data, err
}

// forkWaitLocked serializes forks per source and per target, and waits
// out the provisioning, recovery or deletion of either.
func (m *Manager) forkWaitLocked(source, target string) <-chan struct{} {
	for _, a := range m.archiving {
		if a.workspace != "" {
			return a.done
		}
	}
	if a := m.forkSources[source]; a != nil {
		return a.done
	}
	for _, id := range []string{source, target} {
		if w := m.busyLocked(id); w != nil {
			return w
		}
	}
	return nil
}

// existingFork checks provenance before accessing the source.
func (m *Manager) existingFork(source, target string, seq uint64) (*Session, bool, error) {
	existing, err := m.forkCapture(target)
	if errors.Is(err, os.ErrNotExist) {
		return nil, false, nil
	}
	if err != nil {
		return nil, true, err
	}
	if len(existing) == 0 || existing[0].Session == nil || existing[0].Session.Fork == nil ||
		existing[0].Session.Aside != nil ||
		*existing[0].Session.Fork != (event.Fork{Session: source, Seq: seq}) {
		return nil, true, invalid{errors.New("target belongs to a different request")}
	}
	s, err := m.forkLoad(target)
	return s, true, err
}

func (m *Manager) prepareFork(sourceID, targetID string, seq uint64) ([]event.Event, error) {
	source, err := m.forkCapture(sourceID)
	if err != nil {
		return nil, err
	}
	// a source whose deletion began may already have lost its files.
	if slices.ContainsFunc(source, func(e event.Event) bool { return e.Type == event.TypeDelete }) {
		return nil, ErrClosed
	}
	if err := checkForkWorkspace(source); err != nil {
		return nil, err
	}

	events, err := event.ForkEvents(source, targetID, seq)
	if err != nil {
		return nil, invalid{err}
	}
	return events, nil
}

func validForkRequest(source, target string, seq uint64) bool {
	return event.ValidID(source) && event.ValidID(target) && source != target && seq != 0
}

func eventAttachments(e event.Event) []llm.Attachment {
	var attachments []llm.Attachment
	if e.Input != nil {
		attachments = append(attachments, e.Input.Attachments...)
	}
	if e.Message != nil {
		attachments = append(attachments, e.Message.Attachments...)
	}
	return attachments
}

// reclaimForkBlobs runs under the exclusive target reservation. without a final
// log, blobs belong to an interrupted publication, not a discoverable session.
func (m *Manager) reclaimForkBlobs(target string) error {
	if _, err := os.Lstat(m.path(target)); !errors.Is(err, os.ErrNotExist) {
		if err != nil {
			return err
		}
		return os.ErrExist
	}
	dir := m.blobDir(target)
	info, err := os.Lstat(dir)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if !info.IsDir() {
		return errors.New("orphan attachment path must be a directory, not a symlink or file")
	}
	// nested symlinks are removed themselves, never their targets.
	return os.RemoveAll(dir)
}

// sweepForkStages removes what forks interrupted by a crash staged. Only
// this process stages forks, and it has not started any yet.
func sweepForkStages(dir string) {
	stages, _ := filepath.Glob(filepath.Join(dir, forkStage+"*"))
	for _, stage := range stages {
		_ = os.RemoveAll(stage)
	}
}

func checkForkWorkspace(source []event.Event) error {
	if len(source) > 0 && source[0].Session != nil {
		if source[0].Session.Aside != nil {
			return invalid{
				errors.New(
					"forking an aside requires an explicit executable workspace; create a new normal session",
				),
			}
		}
		if info, err := os.Stat(source[0].Session.Cwd); err != nil || !info.IsDir() {
			return invalid{
				errors.New("fork workspace is unavailable; retain the archived history instead"),
			}
		}
	}
	return nil
}
