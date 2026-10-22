package session

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"syscall"

	"github.com/cirocosta/ev/internal/event"
)

const (
	// maxLogBytes bounds one session log.
	maxLogBytes = 64 << 20
	// endingHeadroom is the room above maxLogBytes for the events that
	// close a turn or the session, so that a full log can still end.
	endingHeadroom = (1 << 20) + reviewHeadroom
	// reviewHeadroom holds the largest JSON-escaped approved record.
	reviewHeadroom = 256 << 10
)

var errLogFull = errors.New("the session log reached its size limit; start a new session")

// journal is the append-only file of a session log: one JSON event per
// line.
type journal struct {
	file journalFile
	size int64
	// path and info name the file, so that a replay can read it again;
	// info is nil when the file cannot be read back.
	path string
	info os.FileInfo
	// ends holds where each line ends, and verbatim whether the line is
	// what encode makes of its event, as a replay sends it. Lines written
	// here are; lines read from an older log are checked when replayed.
	ends     []int64
	verbatim []lineState
}

// lineState tells whether a line of the log holds the bytes that encode
// makes of its event.
type lineState uint8

const (
	lineUnknown lineState = iota
	lineSame
	lineDifferent
)

type journalFile interface {
	Write([]byte) (int, error)
	Sync() error
	Close() error
}

// createJournal creates a new, empty log at path.
func createJournal(path string) (*journal, error) {
	file, err := os.OpenFile(path, os.O_RDWR|os.O_CREATE|os.O_EXCL|os.O_APPEND, 0o600)
	if err != nil {
		return nil, err
	}
	if err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		_ = file.Close()
		return nil, errors.New("session journal already has a writer")
	}
	return &journal{file: file, path: path, info: stat(file)}, nil
}

// stat describes an open log, or is nil when it cannot.
func stat(file *os.File) os.FileInfo {
	info, err := file.Stat()
	if err != nil {
		return nil
	}
	return info
}

// openJournal opens the log at path and reads its events. A torn last
// line, left by a crash during a write, is removed.
func openJournal(path string) (*journal, []event.Event, error) {
	file, err := os.OpenFile(
		path,
		os.O_RDWR|os.O_APPEND|syscall.O_NOFOLLOW|syscall.O_NONBLOCK,
		0o600,
	)
	if err != nil {
		return nil, nil, err
	}
	if err := syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		_ = file.Close()
		return nil, nil, errors.New("session journal already has a writer")
	}
	info, err := file.Stat()
	if err != nil || !info.Mode().IsRegular() || info.Size() > maxLogBytes+endingHeadroom {
		_ = file.Close()
		return nil, nil, errors.New("session journal must be a bounded regular file")
	}
	events, ends, err := readEvents(file)
	var size int64
	if len(ends) > 0 {
		size = ends[len(ends)-1]
	}
	if err == nil {
		err = file.Truncate(size)
	}
	if err != nil {
		_ = file.Close()
		return nil, nil, fmt.Errorf("read %s: %w", path, err)
	}
	j := &journal{
		file: file, size: size, path: path, info: stat(file),
		ends: ends, verbatim: make([]lineState, len(ends)),
	}
	return j, events, nil
}

// readEvents decodes complete lines and returns where each one ends.
// Only the last line may be incomplete or undecodable.
func readEvents(r io.Reader) ([]event.Event, []int64, error) {
	reader := bufio.NewReader(r)
	var (
		events  []event.Event
		ends    []int64
		size    int64
		scratch []byte
	)
	for {
		line, err := readEventLine(reader, &scratch)
		if errors.Is(err, io.EOF) {
			return events, ends, nil
		}
		if err != nil {
			return nil, nil, err
		}
		var e event.Event
		if err := json.Unmarshal(line, &e); err != nil {
			if _, peek := reader.Peek(1); errors.Is(peek, io.EOF) {
				return events, ends, nil
			}
			return nil, nil, fmt.Errorf("line %d: %w", len(events)+1, err)
		}
		events = append(events, e)
		size += int64(len(line))
		ends = append(ends, size)
	}
}

// readEventLine borrows the reader's buffer for short lines and reuses
// scratch for long ones. The caller must decode before reading again.
func readEventLine(reader *bufio.Reader, scratch *[]byte) ([]byte, error) {
	line, err := reader.ReadSlice('\n')
	if !errors.Is(err, bufio.ErrBufferFull) {
		return line, err
	}
	*scratch = append((*scratch)[:0], line...)
	for errors.Is(err, bufio.ErrBufferFull) {
		line, err = reader.ReadSlice('\n')
		*scratch = append(*scratch, line...)
	}
	return *scratch, err
}

// encode returns the log line of e.
func encode(e event.Event) ([]byte, error) {
	data, err := json.Marshal(e)
	if err != nil {
		return nil, err
	}
	return append(data, '\n'), nil
}

// fits reports whether n more bytes keep the log within limit.
func (j *journal) fits(n int, limit int64) error {
	if j.size+int64(n) > limit {
		return errLogFull
	}
	return nil
}

// write appends one encoded event. sync makes it durable before
// returning.
func (j *journal) write(data []byte, sync bool) error {
	n, err := j.file.Write(data)
	if err != nil {
		return err
	}
	if n != len(data) {
		return io.ErrShortWrite
	}
	j.size += int64(len(data))
	j.ends = append(j.ends, j.size)
	j.verbatim = append(j.verbatim, lineSame)
	if sync {
		return j.file.Sync()
	}
	return nil
}

func (j *journal) close() error {
	return errors.Join(j.file.Sync(), j.file.Close())
}
