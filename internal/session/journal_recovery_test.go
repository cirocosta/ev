package session

import (
	"errors"
	"io"
	"os"
	"reflect"
	"syscall"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type recoverableFile struct {
	journalFile
	fault string
}

func (f *recoverableFile) Write(data []byte) (int, error) {
	switch f.fault {
	case "zero":
		return 0, syscall.ENOSPC
	case "partial", "short":
		n, err := f.journalFile.Write(data[:len(data)/2])
		if f.fault == "partial" {
			err = errors.Join(err, syscall.ENOSPC)
		}
		return n, err
	case "full":
		n, err := f.journalFile.Write(data)
		return n, errors.Join(err, syscall.ENOSPC)
	}
	return f.journalFile.Write(data)
}

func (f *recoverableFile) Sync() error {
	if f.fault == "sync" {
		return syscall.ENOSPC
	}
	return f.journalFile.Sync()
}

func (f *recoverableFile) Truncate(size int64) error {
	if f.fault == "truncate" {
		return syscall.EIO
	}
	return f.journalFile.Truncate(size)
}

func TestJournalRetryKeepsCommittedBoundary(t *testing.T) {
	j, err := createJournal(t.TempDir() + "/log")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.close() }()
	first := []byte("{\"seq\":1}\n")
	second := []byte("{\"seq\":2}\n")
	if err := j.write(first, true); err != nil {
		t.Fatal(err)
	}
	file := &recoverableFile{journalFile: j.file, fault: "partial"}
	j.file = file
	if err := j.write(second, true); !errors.Is(err, syscall.ENOSPC) {
		t.Fatalf("initial write = %v", err)
	}
	for _, fault := range []string{"truncate", "zero", "partial", "short", "full", "sync"} {
		file.fault = fault
		if err := j.retry(); err == nil {
			t.Fatalf("%s retry succeeded", fault)
		}
		if j.size != int64(len(first)) || len(j.ends) != 1 || len(j.verbatim) != 1 ||
			string(j.pending) != string(second) {
			t.Fatalf("%s retry changed the committed boundary", fault)
		}
		if err := j.write(first, false); err == nil {
			t.Fatal("another write bypassed pending recovery")
		}
	}
	file.fault = ""
	if err := j.retry(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(j.path)
	if err != nil {
		t.Fatal(err)
	}
	if string(data) != string(first)+string(second) || j.pending != nil || len(j.ends) != 2 {
		t.Fatalf("recovered journal = %q; ends = %v", data, j.ends)
	}
}

func TestSubmitRecoversJournalFailure(t *testing.T) {
	for _, fault := range []string{"zero", "partial", "short", "full", "sync"} {
		t.Run(fault, func(t *testing.T) {
			h := newHarness(t, say("recovered"))
			s := h.create(event.FullAccess)
			file := &recoverableFile{journalFile: s.journal.file, fault: fault}
			s.journal.file = file
			input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "hello"}
			err := s.Submit("a", input)
			if !errors.Is(err, syscall.ENOSPC) && !errors.Is(err, io.ErrShortWrite) {
				t.Fatalf("submit error = %v", err)
			}
			file.fault = ""
			if err := s.Submit("a", input); err != nil {
				t.Fatal(err)
			}
			s.turns.Wait()
			if countType(s, event.TypeInput) != 1 || countType(s, event.TypeTurnEnd) != 1 {
				t.Fatal("retry did not run the original input exactly once")
			}
			assertJournalMatches(t, s)
		})
	}
}

func TestSubmitRecoversFailedAssistantRecord(t *testing.T) {
	h := newHarness(t, say("next answer"))
	s := h.create(event.FullAccess)
	host := diagnosticTurn(t, s)
	host.Text("previous answer")
	file := &recoverableFile{journalFile: s.journal.file, fault: "partial"}
	s.journal.file = file
	if err := host.Record(event.Message{Message: llm.Message{
		Role: llm.Assistant, Text: "previous answer",
	}}); !errors.Is(err, syscall.ENOSPC) {
		t.Fatalf("record error = %v", err)
	}
	file.fault = ""
	submit(t, s, "a", event.Queue, "continue")
	s.turns.Wait()
	if s.Info().Status != StatusIdle {
		t.Fatal("session stayed stuck")
	}
	var previous int
	for _, e := range s.events {
		if e.Message != nil && e.Message.Text == "previous answer" {
			previous++
		}
	}
	if previous != 1 || countType(s, event.TypeTurnEnd) != 2 {
		t.Fatalf("previous answers = %d; want one answer and two ended turns", previous)
	}
	assertJournalMatches(t, s)
}

func assertJournalMatches(t *testing.T, s *Session) {
	t.Helper()
	data, err := os.Open(s.journal.path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = data.Close() }()
	events, ends, err := readEvents(data)
	if err != nil {
		t.Fatal(err)
	}
	if encoded(t, events) != encoded(t, s.events) || !reflect.DeepEqual(ends, s.journal.ends) {
		t.Fatal("durable journal differs from the live event log")
	}
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			t.Fatalf("replay event %d: %v", e.Seq, err)
		}
	}
	if state.LastSeq != s.state.LastSeq || state.Turn != s.state.Turn {
		t.Fatal("replayed control state differs")
	}
}
