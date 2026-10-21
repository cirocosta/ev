package session

import (
	"bytes"
	"encoding/json"
	"io"
	"os"
	"slices"
	"syscall"

	"github.com/cirocosta/ev/internal/event"
)

// replayChunk is how much of the log a replay reads at once, unless one
// line is longer.
const replayChunk = 64 << 10

// logLines is where the lines of a replay are in the session log.
type logLines struct {
	path string
	info os.FileInfo
	// first is the index of the first replayed event, and start where
	// its line starts.
	first int
	start int64
	// ends and verbatim describe each replayed line, as the journal's do;
	// verbatim is a copy that the replay updates as it checks lines.
	ends     []int64
	verbatim []lineState
	checked  bool
}

// logLinesLocked describes the lines of the events from index first on,
// or is nil when the log cannot serve them.
func (s *Session) logLinesLocked(first int) *logLines {
	j := s.journal
	if s.broken != nil || j.info == nil || len(j.ends) != len(s.events) || first >= len(s.events) {
		return nil
	}
	var start int64
	if first > 0 {
		start = j.ends[first-1]
	}
	return &logLines{
		path: j.path, info: j.info, first: first, start: start,
		ends: slices.Clip(j.ends[first:]), verbatim: slices.Clone(j.verbatim[first:]),
	}
}

// WriteReplay writes the replay, each event as a json.Encoder writes it.
// Lines that the log holds byte for byte are copied from the log; the
// other events are encoded, and the log's lines are checked on the way,
// so that the next replay can copy them.
func (sub *Subscription) WriteReplay(w io.Writer) error {
	var line bytes.Buffer
	encoder := json.NewEncoder(&line)
	encode := func(e *event.Event) ([]byte, error) {
		line.Reset()
		err := encoder.Encode(e)
		return line.Bytes(), err
	}
	done := 0
	if lines := sub.lines; lines != nil {
		var err error
		done, err = lines.copy(w, sub.Replay, encode)
		if lines.checked {
			sub.s.markLines(lines)
		}
		if err != nil {
			return err
		}
	}
	for i := done; i < len(sub.Replay); i++ {
		data, err := encode(&sub.Replay[i])
		if err != nil {
			return err
		}
		if _, err := w.Write(data); err != nil {
			return err
		}
	}
	return nil
}

// copy writes the events from the log, reading whole lines a chunk at a
// time, and returns how many it wrote. It stops early, with no error,
// when the log cannot be read, so that the caller encodes the rest.
func (l *logLines) copy(
	w io.Writer,
	events []event.Event,
	encode func(*event.Event) ([]byte, error),
) (int, error) {
	file, err := os.OpenFile(l.path, os.O_RDONLY|syscall.O_NOFOLLOW, 0)
	if err != nil {
		return 0, nil
	}
	defer func() { _ = file.Close() }()
	if info, err := file.Stat(); err != nil || !os.SameFile(info, l.info) {
		return 0, nil
	}
	var chunk []byte
	for i := 0; i < len(events); {
		k := l.chunkEnd(i)
		from := l.startOf(i)
		size := int(l.ends[k-1] - from)
		chunk = slices.Grow(chunk[:0], size)[:size]
		if _, err := file.ReadAt(chunk, from); err != nil {
			return i, nil
		}
		if err := l.writeChunk(w, chunk, events[i:k], i, encode); err != nil {
			return i, err
		}
		i = k
	}
	return len(events), nil
}

// chunkEnd is the end of the chunk that starts at the ith line: whole
// lines up to replayChunk bytes, or the one line when it is longer.
func (l *logLines) chunkEnd(i int) int {
	from := l.startOf(i)
	k := i + 1
	for k < len(l.ends) && l.ends[k]-from <= replayChunk {
		k++
	}
	return k
}

// writeChunk writes the events whose lines chunk holds, the first being
// the ith: runs of verbatim lines as they are, the others encoded.
func (l *logLines) writeChunk(
	w io.Writer,
	chunk []byte,
	events []event.Event,
	i int,
	encode func(*event.Event) ([]byte, error),
) error {
	from := l.startOf(i)
	// span is where the run of verbatim lines not yet written starts.
	span := 0
	for n := range events {
		lo, hi := int(l.startOf(i+n)-from), int(l.ends[i+n]-from)
		data, same, err := l.check(i+n, &events[n], chunk[lo:hi], encode)
		if err != nil {
			return err
		}
		if same {
			continue
		}
		if _, err := w.Write(chunk[span:lo]); err != nil {
			return err
		}
		if _, err := w.Write(data); err != nil {
			return err
		}
		span = hi
	}
	_, err := w.Write(chunk[span:])
	return err
}

// check reports whether the nth line, read as line, holds what encode
// makes of e; when it does not, data is the encoded event.
func (l *logLines) check(
	n int,
	e *event.Event,
	line []byte,
	encode func(*event.Event) ([]byte, error),
) (data []byte, same bool, err error) {
	// a type this server does not know keeps its line as written, payload
	// and all, for a client that may.
	if l.verbatim[n] == lineSame || !event.Known(e.Type) {
		return nil, true, nil
	}
	data, err = encode(e)
	if err != nil || l.verbatim[n] == lineDifferent {
		return data, false, err
	}
	l.checked = true
	if bytes.Equal(data, line) {
		l.verbatim[n] = lineSame
		return nil, true, nil
	}
	l.verbatim[n] = lineDifferent
	return data, false, nil
}

// startOf is where the line of the nth replayed event starts.
func (l *logLines) startOf(n int) int64 {
	if n == 0 {
		return l.start
	}
	return l.ends[n-1]
}

// markLines keeps what a replay learned about the log's lines.
func (s *Session) markLines(l *logLines) {
	s.mu.Lock()
	defer s.mu.Unlock()
	verbatim := s.journal.verbatim[l.first:]
	for n, state := range l.verbatim {
		if state != lineUnknown && verbatim[n] == lineUnknown {
			verbatim[n] = state
		}
	}
}
