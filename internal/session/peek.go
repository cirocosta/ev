package session

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"os"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// peek describes a log that is not loaded from its session event, its
// first input, and its tail.
func (m *Manager) peek(id string) (Info, error) {
	file, err := os.Open(m.path(id))
	if err != nil {
		return Info{}, err
	}
	defer func() { _ = file.Close() }()
	tail, err := m.tail(id, file)
	if err != nil {
		return Info{}, err
	}
	info := Info{ID: id, Status: StatusIdle, Meta: meta(tail.meta)}
	// the last event's time, as a loaded session reports: the file's
	// time moves when nothing happened, and reordered listings.
	info.Updated = tail.last.Time
	scanner := bufio.NewScanner(file)
	scanner.Buffer(nil, maxLogBytes)
	for scanner.Scan() && info.Title == "" {
		var e event.Event
		if json.Unmarshal(scanner.Bytes(), &e) != nil {
			break
		}
		switch {
		case e.Session != nil:
			info.Cwd = e.Session.Cwd
			info.Parent = e.Session.Parent
			info.Routine = e.Session.Routine
			info.Model, info.Effort = e.Session.Settings.Model, e.Session.Settings.Effort
		case e.Input != nil:
			info.Title = event.Title(e.Input.Text)
		}
	}
	if t := tail.meta.Title; t != nil {
		info.Title = t.Text
	}
	switch {
	case tail.last.Type == event.TypeClose:
		info.Status = StatusClosed
	case tail.last.TurnEnd != nil:
		info.Ended = ended(tail.last.TurnEnd, tail.last.Time)
	}
	return info, nil
}

// tailCache remembers what peek needs from the whole of a log that is not
// loaded. Such a log does not change until it loads, so its size and time
// identify it.
type tailCache struct {
	mu   sync.Mutex
	logs map[string]logTail
}

// logTail is the meta a log's edits fold to and its last event that is
// not an edit, which tells whether the session closed and how its last
// turn ended.
type logTail struct {
	size int64
	mod  time.Time
	meta event.Meta
	last event.Event
}

func (m *Manager) tail(id string, file *os.File) (logTail, error) {
	stat, err := file.Stat()
	if err != nil {
		return logTail{}, err
	}
	m.tails.mu.Lock()
	cached, ok := m.tails.logs[id]
	m.tails.mu.Unlock()
	if ok && cached.size == stat.Size() && cached.mod.Equal(stat.ModTime()) {
		return cached, nil
	}
	tail, err := readTail(file)
	if err != nil {
		return logTail{}, err
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return logTail{}, err
	}
	tail.size, tail.mod = stat.Size(), stat.ModTime()
	m.tails.mu.Lock()
	if m.tails.logs == nil {
		m.tails.logs = make(map[string]logTail)
	}
	m.tails.logs[id] = tail
	m.tails.mu.Unlock()
	return tail, nil
}

// recentLines is how many of the last lines readTail keeps, so that a
// line it cannot decode is stepped over, as loading does.
const recentLines = 8

// readTail reads a log once, decoding only its meta edits and its last
// event that is not one.
func readTail(r io.Reader) (logTail, error) {
	var (
		tail   logTail
		recent [][]byte
	)
	err := completeLines(r, func(line []byte) {
		if string(lineType(line)) != event.TypeMeta {
			recent = append(recent, line)
			if len(recent) > recentLines {
				recent = recent[1:]
			}
			return
		}
		var e event.Event
		if json.Unmarshal(line, &e) == nil && e.Meta != nil {
			tail.meta.Edit(*e.Meta, e.Time)
		}
	})
	if err != nil {
		return logTail{}, err
	}
	last, ok := newest(recent)
	if !ok {
		return logTail{}, errors.New("the log holds no event")
	}
	tail.last = last
	return tail, nil
}

// newest decodes the last of lines that holds an event.
func newest(lines [][]byte) (event.Event, bool) {
	for i := len(lines) - 1; i >= 0; i-- {
		var e event.Event
		if json.Unmarshal(lines[i], &e) == nil && !e.Time.IsZero() {
			return e, true
		}
	}
	return event.Event{}, false
}

// completeLines calls f with each line of r that ends in a newline; a
// torn last line, from a crash, is skipped as loading skips it.
func completeLines(r io.Reader, f func(line []byte)) error {
	reader := bufio.NewReader(r)
	for {
		line, err := reader.ReadBytes('\n')
		if errors.Is(err, io.EOF) {
			return nil
		}
		if err != nil {
			return err
		}
		f(line)
	}
}

// lineType returns the type of the event on a log line without decoding
// it: the first "type" key is the event's, since seq and time precede it.
func lineType(line []byte) []byte {
	const key = `"type":"`
	start := bytes.Index(line, []byte(key))
	if start < 0 {
		return nil
	}
	rest := line[start+len(key):]
	end := bytes.IndexByte(rest, '"')
	if end < 0 {
		return nil
	}
	return rest[:end]
}
