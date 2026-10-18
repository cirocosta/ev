package session

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"

	"github.com/cirocosta/gx/internal/event"
)

const (
	// maxLogBytes bounds one session log.
	maxLogBytes = 64 << 20
	// endingHeadroom is the room above maxLogBytes for the events that
	// close a turn or the session, so that a full log can still end.
	endingHeadroom = 1 << 20
)

var errLogFull = errors.New("the session log reached its size limit; start a new session")

// journal is the append-only file of a session log: one JSON event per
// line.
type journal struct {
	file *os.File
	size int64
}

// createJournal creates a new, empty log at path.
func createJournal(path string) (*journal, error) {
	file, err := os.OpenFile(path, os.O_RDWR|os.O_CREATE|os.O_EXCL|os.O_APPEND, 0o600)
	if err != nil {
		return nil, err
	}
	return &journal{file: file}, nil
}

// openJournal opens the log at path and reads its events. A torn last
// line, left by a crash during a write, is removed.
func openJournal(path string) (*journal, []event.Event, error) {
	file, err := os.OpenFile(path, os.O_RDWR|os.O_APPEND, 0o600)
	if err != nil {
		return nil, nil, err
	}
	events, size, err := readEvents(file)
	if err == nil {
		err = file.Truncate(size)
	}
	if err != nil {
		_ = file.Close()
		return nil, nil, fmt.Errorf("read %s: %w", path, err)
	}
	return &journal{file: file, size: size}, events, nil
}

// readEvents decodes complete lines and returns the size they take. Only
// the last line may be incomplete or undecodable.
func readEvents(r io.Reader) ([]event.Event, int64, error) {
	reader := bufio.NewReader(r)
	var (
		events []event.Event
		size   int64
	)
	for {
		line, err := reader.ReadBytes('\n')
		if errors.Is(err, io.EOF) {
			return events, size, nil
		}
		if err != nil {
			return nil, 0, err
		}
		var e event.Event
		if err := json.Unmarshal(line, &e); err != nil {
			if _, peek := reader.Peek(1); errors.Is(peek, io.EOF) {
				return events, size, nil
			}
			return nil, 0, fmt.Errorf("line %d: %w", len(events)+1, err)
		}
		events = append(events, e)
		size += int64(len(line))
	}
}

// encode returns the log line of e.
func encode(e event.Event) ([]byte, error) {
	data, err := json.Marshal(e)
	if err != nil {
		return nil, err
	}
	return append(bytes.TrimSpace(data), '\n'), nil
}

// fits reports whether n more bytes fit in the log; ending events may use
// the headroom.
func (j *journal) fits(n int, ending bool) error {
	limit := int64(maxLogBytes)
	if ending {
		limit += endingHeadroom
	}
	if j.size+int64(n) > limit {
		return errLogFull
	}
	return nil
}

// write appends one encoded event. sync makes it durable before
// returning.
func (j *journal) write(data []byte, sync bool) error {
	if _, err := j.file.Write(data); err != nil {
		return err
	}
	j.size += int64(len(data))
	if sync {
		return j.file.Sync()
	}
	return nil
}

func (j *journal) close() error {
	return errors.Join(j.file.Sync(), j.file.Close())
}
