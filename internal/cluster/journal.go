// Package cluster coordinates owned worker machines without mirroring guest
// session state.
package cluster

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/fsutil"
)

const (
	maxMachineEventBytes = 16 << 10
	maxMachineLogBytes   = 8 << 20
	machineLogHeadroom   = 64 << 10
)

var errMachineLogFull = errors.New("machine journal is full; retain it and stop the worker")

// machineJournal has one supervisor owner; its methods are not concurrent.
// A successful append proves journal durability, never process liveness.
type machineJournal struct {
	file     machineJournalFile
	state    event.MachineState
	size     int64
	syncDir  func() error
	broken   error
	closed   bool
	closeErr error
}

// machineJournalFile is the physical writer seam for uncertain-write tests.
type machineJournalFile interface {
	Write([]byte) (int, error)
	Sync() error
	Close() error
}

// createMachineJournal publishes a fully synced initial intent exclusively.
// The parent must be caller-controlled. A crash cannot publish an empty log.
func createMachineJournal(path string, initial event.MachineEvent) (*machineJournal, error) {
	file, err := os.CreateTemp(filepath.Dir(path), ".machine-journal-*")
	if err != nil {
		return nil, err
	}
	defer func() { _ = os.Remove(file.Name()) }()
	j, err := lockedMachineJournal(file, path)
	if err != nil {
		return nil, err
	}
	if err := j.Append(initial); err != nil {
		return nil, errors.Join(err, j.Close())
	}
	if err := publishMachineJournal(file.Name(), path); err != nil {
		return nil, errors.Join(err, j.Close())
	}
	return j, nil
}

func publishMachineJournal(staging, path string) error {
	// link publishes without replacing another creator's journal or its lock.
	if err := os.Link(staging, path); err != nil {
		return err
	}
	if err := os.Remove(staging); err != nil {
		return err
	}
	return syncMachineDirectory(filepath.Dir(path))
}

func lockedMachineJournal(file *os.File, path string) (*machineJournal, error) {
	if err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		_ = file.Close()
		if errors.Is(err, syscall.EWOULDBLOCK) {
			return nil, fsutil.ErrLocked
		}
		return nil, err
	}
	return &machineJournal{file: file, syncDir: func() error {
		return syncMachineDirectory(filepath.Dir(path))
	}}, nil
}

// openMachineJournal validates every complete record before repairing a torn
// tail. Recovered bytes authorize effects only after both sync barriers pass.
func openMachineJournal(path string) (*machineJournal, error) {
	file, err := openMachineFile(path, os.O_RDWR|os.O_APPEND)
	if err != nil {
		return nil, err
	}
	j, err := lockedMachineJournal(file, path)
	if err != nil {
		return nil, err
	}
	if err := j.recover(file); err != nil {
		_ = file.Close()
		return nil, err
	}
	return j, nil
}

func (j *machineJournal) recover(file *os.File) error {
	state, end, err := readMachineRecords(file)
	if err != nil {
		return err
	}
	if err := file.Truncate(end); err != nil {
		return err
	}
	if err := file.Sync(); err != nil {
		return err
	}
	if err := j.syncDir(); err != nil {
		return err
	}
	j.state, j.size = state, end
	return nil
}

func openMachineFile(path string, flags int) (*os.File, error) {
	file, err := os.OpenFile(path, flags|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0o600)
	if err != nil {
		return nil, err
	}
	if err := checkMachineFile(file); err != nil {
		_ = file.Close()
		return nil, err
	}
	return file, nil
}

func checkMachineFile(file *os.File) error {
	info, err := file.Stat()
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() || info.Size() > maxMachineLogBytes+machineLogHeadroom {
		return errors.New("machine journal must be a bounded regular file")
	}
	stat, ok := info.Sys().(*syscall.Stat_t)
	if !ok || stat.Uid != uint32(os.Geteuid()) || info.Mode().Perm()&0o077 != 0 {
		return errors.New("machine journal must be private to its owning user")
	}
	return nil
}

// readMachineState observes a complete prefix without repairing, creating or
// locking a journal. Returned readiness is recorded history, not live status.
func readMachineState(path string) (event.MachineState, error) {
	file, err := openMachineFile(path, os.O_RDONLY)
	if err != nil {
		return event.MachineState{}, err
	}
	defer func() { _ = file.Close() }()
	state, _, err := readMachineRecords(file)
	return state, err
}

func readMachineRecords(file *os.File) (event.MachineState, int64, error) {
	info, err := file.Stat()
	if err != nil {
		return event.MachineState{}, 0, err
	}
	if info.Size() > maxMachineLogBytes+machineLogHeadroom {
		return event.MachineState{}, 0, errors.New("machine journal exceeds its size limit")
	}
	// cap status to the size observed at entry, even while a writer appends.
	data, err := io.ReadAll(io.NewSectionReader(file, 0, info.Size()))
	if err != nil {
		return event.MachineState{}, 0, err
	}
	return foldMachineRecords(data)
}

func foldMachineRecords(data []byte) (event.MachineState, int64, error) {
	var state event.MachineState
	var end int64
	for len(data) > 0 {
		line, rest, complete := bytes.Cut(data, []byte{'\n'})
		if !complete {
			break
		}
		next, err := foldMachineLine(state, line)
		if err != nil {
			return event.MachineState{}, 0, fmt.Errorf(
				"machine journal record %d: %w",
				state.Seq+1,
				err,
			)
		}
		state, data = next, rest
		end += int64(len(line) + 1)
	}
	if state.Seq == 0 {
		return state, 0, errors.New("machine journal has no complete creation intent")
	}
	return state, end, nil
}

func foldMachineLine(state event.MachineState, line []byte) (event.MachineState, error) {
	if len(line)+1 > maxMachineEventBytes {
		return state, errors.New("machine event exceeds its size limit")
	}
	if err := uniqueMachineJSON(json.NewDecoder(bytes.NewReader(line))); err != nil {
		return state, err
	}
	decoder := json.NewDecoder(bytes.NewReader(line))
	decoder.DisallowUnknownFields()
	var e event.MachineEvent
	if err := decoder.Decode(&e); err != nil {
		return state, err
	}
	if err := decoder.Decode(new(any)); !errors.Is(err, io.EOF) {
		return state, errors.New("machine journal record must contain exactly one event")
	}
	return event.ApplyMachine(state, e)
}

// uniqueMachineJSON rejects ambiguous duplicate fields before typed decoding.
func uniqueMachineJSON(decoder *json.Decoder) error {
	token, err := decoder.Token()
	if err != nil {
		return err
	}
	switch token {
	case json.Delim('{'):
		return uniqueMachineObject(decoder)
	case json.Delim('['):
		for decoder.More() {
			if err := uniqueMachineJSON(decoder); err != nil {
				return err
			}
		}
		_, err = decoder.Token()
	}
	return err
}

func uniqueMachineObject(decoder *json.Decoder) error {
	seen := make(map[string]bool)
	for decoder.More() {
		token, err := decoder.Token()
		if err != nil {
			return err
		}
		key, ok := token.(string)
		if !ok || !canonicalMachineKey(key) || seen[key] {
			return errors.New("machine journal record has a repeated or invalid field")
		}
		seen[key] = true
		if err := uniqueMachineJSON(decoder); err != nil {
			return err
		}
	}
	_, err := decoder.Token()
	return err
}

func canonicalMachineKey(key string) bool {
	// encoding/json also accepts case-folded aliases; journal keys do not.
	for _, c := range key {
		if c != '_' && (c < 'a' || c > 'z') && (c < '0' || c > '9') {
			return false
		}
	}
	return key != ""
}

// Append assigns sequence and time; failed validation has no physical effects.
// Uncertain writes poison this writer until it is closed and recovered.
func (j *machineJournal) Append(e event.MachineEvent) error {
	if j.closed {
		return os.ErrClosed
	}
	if j.broken != nil {
		return j.broken
	}
	e.Seq, e.Time = j.state.Seq+1, time.Now().UTC()
	next, err := event.ApplyMachine(j.state, e)
	if err != nil {
		return err
	}
	data, err := encodeMachineEvent(e)
	if err != nil {
		return err
	}
	if j.size+int64(len(data)) > machineAppendLimit(e.Type) {
		return errMachineLogFull
	}
	if err := j.persist(data); err != nil {
		j.broken = fmt.Errorf(
			"machine journal durability is uncertain; recover before retrying: %w",
			err,
		)
		return j.broken
	}
	j.state, j.size = next, j.size+int64(len(data))
	return nil
}

func encodeMachineEvent(e event.MachineEvent) ([]byte, error) {
	data, err := json.Marshal(e)
	if err != nil {
		return nil, err
	}
	if len(data)+1 > maxMachineEventBytes {
		return nil, errors.New("machine event exceeds its size limit")
	}
	return append(data, '\n'), nil
}

func machineAppendLimit(kind string) int64 {
	switch kind {
	case event.TypeMachineStopped:
		return maxMachineLogBytes + machineLogHeadroom
	case event.TypeMachineStop:
		return maxMachineLogBytes + machineLogHeadroom - maxMachineEventBytes
	case event.TypeMachineFailure:
		return maxMachineLogBytes + machineLogHeadroom - 2*maxMachineEventBytes
	default:
		return maxMachineLogBytes
	}
}

func (j *machineJournal) persist(data []byte) error {
	n, err := j.file.Write(data)
	if err != nil {
		return err
	}
	if n != len(data) {
		return io.ErrShortWrite
	}
	if err := j.file.Sync(); err != nil {
		return err
	}
	return j.syncDir()
}

// State is the last fully synced fold. The value contains no mutable aliases.
func (j *machineJournal) State() event.MachineState { return j.state }

func (j *machineJournal) Close() error {
	if j.closed {
		return j.closeErr
	}
	j.closed = true
	j.closeErr = errors.Join(j.broken, j.file.Close())
	return j.closeErr
}

func syncMachineDirectory(path string) error {
	dir, err := os.Open(path)
	if err != nil {
		return err
	}
	return errors.Join(dir.Sync(), dir.Close())
}
