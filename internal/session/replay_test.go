package session

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// encoded is the replay as the stream encoded it before replays read
// the log.
func encoded(t *testing.T, events []event.Event) string {
	t.Helper()
	var b bytes.Buffer
	encoder := json.NewEncoder(&b)
	for i := range events {
		if err := encoder.Encode(&events[i]); err != nil {
			t.Fatal(err)
		}
	}
	return b.String()
}

func replayed(t *testing.T, sub *Subscription) string {
	t.Helper()
	var b bytes.Buffer
	if err := sub.WriteReplay(&b); err != nil {
		t.Fatal(err)
	}
	return b.String()
}

// tweak appends a settings event, which the log does not sync.
func tweak(t *testing.T, s *Session, i int) {
	t.Helper()
	s.mu.Lock()
	defer s.mu.Unlock()
	err := s.appendLocked(event.Event{
		Type: event.TypeSettings, Settings: &event.Change{Effort: fmt.Sprintf("e<%d>", i)},
	})
	if err != nil {
		t.Error(err)
	}
}

func TestReplayIsTheEncodedEvents(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	for i := range 50 {
		tweak(t, s, i)
	}
	for _, after := range []uint64{0, 1, 25, 50} {
		sub, err := s.Subscribe(after, "")
		if err != nil {
			t.Fatal(err)
		}
		if sub.lines == nil {
			t.Fatalf("after %d: the replay does not read the log", after)
		}
		if got, want := replayed(t, sub), encoded(t, sub.Replay); got != want {
			t.Fatalf("after %d: replay\n%s\nwant\n%s", after, got, want)
		}
		sub.Close()
	}
	sub, err := s.Subscribe(s.snapshot().LastSeq, "")
	if err != nil {
		t.Fatal(err)
	}
	defer sub.Close()
	if got := replayed(t, sub); got != "" {
		t.Fatalf("empty replay = %q", got)
	}
}

// oldLog writes a log whose lines a current server would encode
// otherwise: other key orders, a field it no longer knows, another time
// format. It returns the id.
func oldLog(t *testing.T, h *harness) string {
	t.Helper()
	id := event.NewID()
	lines := []string{
		fmt.Sprintf(`{"type":"session","seq":1,"time":"2026-10-18T22:21:56.5+00:00",`+
			`"session":{"id":%q,"cwd":%q,"settings":{"model":"fake","permissions":"full-access"}}}`,
			id, h.dir),
		`{"seq":2,"time":"2026-10-18T22:21:57Z","type":"settings","settings":{"effort":"low"}}`,
		`{"seq":3,"time":"2026-10-18T22:21:58Z","type":"settings","settings":{"effort":"high"},"legacy":1}`,
		`{"seq":4,"time":"2026-10-18T22:21:59Z","type":"settings","settings":{"effort":"a<b"}}`,
	}
	path := filepath.Join(h.manager.deps.Dir, id+".jsonl")
	if err := os.WriteFile(path, []byte(strings.Join(lines, "\n")+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	return id
}

func TestReplayOfAnOldLogChecksItsLines(t *testing.T) {
	h := newHarness(t)
	s, err := h.manager.Get(oldLog(t, h))
	if err != nil {
		t.Fatal(err)
	}
	tweak(t, s, 1)
	want := []lineState{lineDifferent, lineSame, lineDifferent, lineDifferent, lineSame}
	for round := range 3 {
		sub := subscribe(t, s)
		if got, want := replayed(t, sub), encoded(t, sub.Replay); got != want {
			t.Fatalf("round %d: replay\n%s\nwant\n%s", round, got, want)
		}
		sub.Close()
		s.mu.Lock()
		got := slices.Clone(s.journal.verbatim)
		s.mu.Unlock()
		if !slices.Equal(got, want) {
			t.Fatalf("round %d: lines %s, want %v", round, got, want)
		}
	}
	// a replay of the end checks only the lines it sends.
	other, err := h.manager.Get(oldLog(t, h))
	if err != nil {
		t.Fatal(err)
	}
	sub, err := other.Subscribe(2, "")
	if err != nil {
		t.Fatal(err)
	}
	if got, want := replayed(t, sub), encoded(t, sub.Replay); got != want {
		t.Fatalf("replay after 2\n%s\nwant\n%s", got, want)
	}
	sub.Close()
	other.mu.Lock()
	defer other.mu.Unlock()
	partial := []lineState{lineUnknown, lineUnknown, lineDifferent, lineDifferent}
	if got := other.journal.verbatim; !slices.Equal(got, partial) {
		t.Fatalf("lines after a partial replay: %s", got)
	}
}

func TestReplayEncodesWhenTheLogIsReplaced(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	for i := range 5 {
		tweak(t, s, i)
	}
	sub := subscribe(t, s)
	defer sub.Close()
	path := s.journal.path
	if err := os.Rename(path, path+".old"); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, bytes.Repeat([]byte("x"), 4096), 0o600); err != nil {
		t.Fatal(err)
	}
	if got, want := replayed(t, sub), encoded(t, sub.Replay); got != want {
		t.Fatalf("replay\n%s\nwant\n%s", got, want)
	}
}

// TestReplayThenLiveHasNoGapsUnderAppends replays a log while events are
// appended, then follows: every sequence number arrives once, in order.
func TestReplayThenLiveHasNoGapsUnderAppends(t *testing.T) {
	h := newHarness(t)
	for _, loaded := range []bool{false, true} {
		var s *Session
		if loaded {
			var err error
			if s, err = h.manager.Get(oldLog(t, h)); err != nil {
				t.Fatal(err)
			}
		} else {
			s = h.create(event.FullAccess)
		}
		for i := range 300 {
			tweak(t, s, i)
		}
		const appends = 300
		var wg sync.WaitGroup
		// a failure waits for the appends, which report to t.
		defer wg.Wait()
		start := make(chan struct{})
		wg.Go(func() {
			<-start
			for i := range appends {
				tweak(t, s, 1000+i)
			}
		})
		for _, after := range []uint64{0, 7} {
			sub, err := s.Subscribe(after, "")
			if err != nil {
				t.Fatal(err)
			}
			if after == 0 {
				close(start)
			}
			text := replayed(t, sub)
			if want := encoded(t, sub.Replay); text != want {
				t.Fatalf(
					"loaded %v after %d: replay differs from the encoded events",
					loaded,
					after,
				)
			}
			next := after + 1
			for line := range strings.Lines(text) {
				var e event.Event
				if err := json.Unmarshal([]byte(line), &e); err != nil {
					t.Fatal(err)
				}
				if e.Seq != next {
					t.Fatalf(
						"loaded %v after %d: replay has %d, want %d",
						loaded,
						after,
						e.Seq,
						next,
					)
				}
				next++
			}
			wg.Wait()
			last := s.snapshot().LastSeq
			timeout := time.After(10 * time.Second)
			for next <= last {
				select {
				case e := <-sub.C:
					if e.Seq != next {
						t.Fatalf(
							"loaded %v after %d: live has %d, want %d",
							loaded,
							after,
							e.Seq,
							next,
						)
					}
					next++
				case <-timeout:
					t.Fatalf("loaded %v after %d: waiting for %d of %d", loaded, after, next, last)
				}
			}
			sub.Close()
		}
	}
}
