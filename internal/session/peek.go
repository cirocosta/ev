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
// first input, and its tail. A log that is not loaded does not change
// until it loads, so its size and time identify the description.
func (m *Manager) peek(id string) (Info, error) {
	stat, err := os.Stat(m.path(id))
	if err != nil {
		return Info{}, err
	}
	m.peeks.mu.Lock()
	cached, ok := m.peeks.logs[id]
	m.peeks.mu.Unlock()
	if ok && cached.size == stat.Size() && cached.mod.Equal(stat.ModTime()) {
		return copyArchiveInfo(cached.info), nil
	}
	info, err := m.describe(id)
	if err != nil {
		return Info{}, err
	}
	m.peeks.mu.Lock()
	if m.peeks.logs == nil {
		m.peeks.logs = make(map[string]peeked)
	}
	m.peeks.logs[id] = peeked{size: stat.Size(), mod: stat.ModTime(), info: info}
	m.peeks.mu.Unlock()
	return copyArchiveInfo(info), nil
}

// peekCache remembers what peek made of logs that are not loaded.
type peekCache struct {
	mu   sync.Mutex
	logs map[string]peeked
}

type peeked struct {
	size int64
	mod  time.Time
	info Info
}

// describe reads a log that is not loaded: its tail, then its start
// until the first input.
func (m *Manager) describe(id string) (Info, error) {
	file, err := openReadLog(m.path(id))
	if err != nil {
		return Info{}, err
	}
	defer func() { _ = file.Close() }()
	tail, err := readTail(file)
	if err != nil {
		return Info{}, err
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return Info{}, err
	}
	info := Info{
		SourceSeq:       tail.sourceSeq,
		ID:              id,
		Status:          StatusIdle,
		Meta:            meta(tail.meta),
		Archive:         copyArchive(tail.archive),
		Review:          tail.review.Copy(),
		WorkflowPending: tail.workflowPending != "",
	}
	// the last event's time, as a loaded session reports: the file's
	// time moves when nothing happened, and reordered listings.
	info.Updated = tail.last.Time
	if tail.mailAfter {
		info.Updated = tail.mailTime
	}
	if err := peekPrefix(file, &info); err != nil {
		return Info{}, err
	}
	if err := describeAside(file, &info); err != nil {
		return Info{}, err
	}
	info.Label, err = peekObservation(file, tail.observation)
	if err != nil {
		return Info{}, err
	}
	if t := tail.meta.Title; t != nil {
		info.Title = t.Text
	}
	switch {
	case tail.archive != nil || tail.last.Type == event.TypeClose:
		info.Status = StatusClosed
	case tail.last.TurnEnd != nil:
		info.Ended = ended(tail.last.TurnEnd, tail.last.Time)
	}
	return info, nil
}

// logTail is the meta a log's edits fold to and its last event that is
// not an edit, which tells whether the session closed and how its last
// turn ended.
type logTail struct {
	sourceSeq       uint64
	mailTime        time.Time
	mailAfter       bool
	meta            event.Meta
	archive         *event.Archive
	observation     bool
	last            event.Event
	review          *event.ArchiveReview
	workflowPending string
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
		kind := string(lineType(line))
		tail.readSourceSequence(kind, line)
		tail.readObservationKind(kind)
		tail.readArchive(kind, line)
		tail.readWorkflow(kind, line)
		if !tail.operationalLine(kind, line) {
			return
		}
		var reuse []byte
		if len(recent) == recentLines {
			reuse = recent[0]
			copy(recent, recent[1:])
			recent = recent[:recentLines-1]
		}
		recent = append(recent, append(reuse[:0], line...))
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
// torn last line, from a crash, is skipped as loading skips it. f must
// copy any bytes it retains before returning.
func completeLines(r io.Reader, f func(line []byte)) error {
	reader := bufio.NewReader(r)
	var scratch []byte
	for {
		line, err := readEventLine(reader, &scratch)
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
	_, rest, ok := bytes.Cut(line, []byte(`"type":"`))
	if !ok {
		return nil
	}
	kind, _, ok := bytes.Cut(rest, []byte(`"`))
	if !ok {
		return nil
	}
	return kind
}

func peekPrefix(r io.Reader, info *Info) error {
	scanner := bufio.NewScanner(r)
	scanner.Buffer(nil, maxLogBytes)
	var prefix event.State
	var prefixBytes int
	for scanner.Scan() && info.Title == "" {
		var e event.Event
		if json.Unmarshal(scanner.Bytes(), &e) != nil {
			break
		}
		prefixBytes += len(scanner.Bytes())
		if err := foldProvisioning(&prefix, info, e, prefixBytes); err != nil {
			return err
		}
		info.header(e)
	}
	return scanner.Err()
}

func foldProvisioning(prefix *event.State, info *Info, e event.Event, n int) error {
	if e.Session != nil && e.Session.Companion != nil {
		return ErrNotFound
	}
	managed := prefix.Session.Workspace != nil || (e.Session != nil && e.Session.Workspace != nil)
	if !managed || prefix.Runnable() {
		return nil
	}
	if n > maxProvisioningBytes {
		return errors.New("managed provisioning prefix exceeds limit")
	}
	if err := prefix.Apply(e); err != nil {
		return err
	}
	if prefix.Runnable() {
		info.Status = StatusIdle
	}
	info.managed(*prefix)
	return nil
}

func (info *Info) header(e event.Event) {
	switch {
	case e.Session != nil:
		info.Created = e.Time
		info.Cwd = e.Session.Cwd
		info.General = e.Session.General
		info.Fork = e.Session.Fork
		info.Aside = e.Session.Aside
		info.Parent = e.Session.Parent
		info.Routine = routineInfo(e.Session.Routine)
		info.Model, info.Effort = e.Session.Settings.Model, e.Session.Settings.Effort
		if e.Session.Discovery != nil {
			discovery := *e.Session.Discovery
			info.Discovery = &discovery
			info.Repo = discovery.Repository
		}
	case e.Input != nil:
		info.Title = event.Title(e.Input.Text)
	}
}

// routineInfo excludes the recovery payload without changing the durable header.
func routineInfo(run *event.RoutineRun) *event.RoutineRun {
	if run == nil {
		return nil
	}
	result := *run
	result.Input = nil
	if run.Source != nil {
		source := *run.Source
		source.Labels = append([]string(nil), run.Source.Labels...)
		result.Source = &source
	}
	return &result
}

func copyArchiveInfo(info Info) Info {
	info.Label = cloneCompanionLabel(info.Label)
	info.Routine = routineInfo(info.Routine)
	info.Archive = copyArchive(info.Archive)
	info.Review = info.Review.Copy()
	return info
}

func (tail *logTail) readArchive(kind string, line []byte) {
	if kind == event.TypeArchiveReview {
		tail.readReview(line)
		return
	}
	if kind != event.TypeArchive {
		return
	}
	var e event.Event
	if json.Unmarshal(line, &e) == nil && e.Archive != nil && !e.Time.IsZero() {
		tail.archive = copyArchive(e.Archive)
	}
}

func (tail *logTail) readObservationKind(kind string) {
	if kind == event.TypeObservation || kind == event.TypeBugReport {
		tail.observation = true
	}
}

func peekObservation(file *os.File, present bool) (*event.Label, error) {
	if !present {
		return nil, nil
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return nil, err
	}
	state, err := readState(file)
	if err != nil {
		return nil, err
	}
	return cloneCompanionLabel(state.Label), nil
}

// readState uses the replay fold without retaining a second copy of the log.
func readState(r io.Reader) (event.State, error) {
	var state event.State
	reader := eventReader{reader: bufio.NewReader(r)}
	for {
		e, err := reader.next()
		if errors.Is(err, io.EOF) {
			return state, nil
		}
		if err != nil {
			return event.State{}, err
		}
		if err := state.Apply(*e); err != nil {
			return event.State{}, err
		}
	}
}

func (tail *logTail) operationalLine(kind string, line []byte) bool {
	if kind == event.TypeMail {
		var e event.Event
		if json.Unmarshal(line, &e) == nil && e.Mail != nil && !e.Time.IsZero() {
			tail.mailTime, tail.mailAfter = e.Time, true
		}
		return false
	}
	if kind == event.TypeObservation || kind == event.TypeBugReport {
		return false
	}
	if kind != event.TypeMeta {
		tail.mailAfter = false
		return true
	}
	var e event.Event
	if json.Unmarshal(line, &e) == nil && e.Meta != nil {
		tail.meta.Edit(*e.Meta, e.Time)
	}
	return false
}

func (tail *logTail) readReview(line []byte) {
	var e event.Event
	if json.Unmarshal(line, &e) == nil && e.Review != nil && !e.Time.IsZero() &&
		tail.review == nil {
		tail.review = e.Review.Copy()
	}
}

// readWorkflow keeps only the first input identity, never its payload or history.
func (tail *logTail) readWorkflow(kind string, line []byte) {
	switch kind {
	case event.TypeSession, event.TypeInput, event.TypeClose:
	default:
		return
	}
	var e event.Event
	if json.Unmarshal(line, &e) != nil || e.Time.IsZero() {
		return
	}
	switch {
	case e.Session != nil:
		if run := e.Session.Routine; run != nil && run.Input != nil {
			tail.workflowPending = run.Input.ID
		}
	case e.Input != nil:
		if e.Input.ID == tail.workflowPending {
			tail.workflowPending = ""
		}
	case e.Type == event.TypeClose:
		tail.workflowPending = ""
	}
}

func describeAside(file *os.File, info *Info) error {
	if info.Aside == nil {
		return nil
	}
	stat, err := file.Stat()
	if err != nil {
		return err
	}
	if stat.Size() > maxLogBytes+endingHeadroom {
		return errors.New("source log must be a bounded regular file")
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return err
	}
	state, err := readState(io.LimitReader(file, maxLogBytes+endingHeadroom+1))
	if err != nil {
		return err
	}
	info.AsideClosing = state.AsideClosing
	return nil
}
