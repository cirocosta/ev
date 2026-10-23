package session

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func companionSource(t *testing.T, s *Session, text string) {
	t.Helper()
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.appendLocked(
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: event.NewID(), Mode: event.Queue, Text: text},
		},
	); err != nil {
		t.Fatal(err)
	}
}

func companionReply(_ context.Context, _ llm.Request, _ llm.Stream) (llm.Response, error) {
	return llm.Response{
		Message: llm.Message{
			Role: llm.Assistant,
			Text: `{"label":{"title":"Observed","summary":"Recorded progress","state":"working"},"milestones":[]}`,
		},
	}, nil
}

func TestCompanionIncrementalPrefixAndIsolation(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	p := &fake{steps: []step{companionReply, companionReply}}
	companionSource(t, s, "first")
	label, err := h.manager.Observe(context.Background(), id, p)
	if err != nil || label == nil {
		t.Fatalf("observe: %v %v", label, err)
	}
	if _, err = h.manager.Observe(context.Background(), id, p); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 1 {
		t.Fatal("self-loop")
	}
	companionSource(t, s, "second")
	if _, err = h.manager.Observe(context.Background(), id, p); err != nil {
		t.Fatal(err)
	}
	a, b := p.request(0), p.request(1)
	if a.Session != event.CompanionID(id) || a.CacheKey != a.Session || len(a.Tools) != 0 ||
		a.Blob != nil {
		t.Fatal("capability/cache identity leak")
	}
	if !reflect.DeepEqual(a.Messages, b.Messages[:len(a.Messages)]) {
		t.Fatal("unstable prefix")
	}
	var input struct {
		Sources []companionSourceRecord `json:"sources"`
	}
	if err := json.Unmarshal([]byte(b.Messages[len(b.Messages)-1].Text), &input); err != nil {
		t.Fatal(err)
	}
	if len(input.Sources) != 1 || input.Sources[0].Seq <= label.Through {
		t.Fatalf("not incremental: %+v", input)
	}
	infos, err := h.manager.List()
	if err != nil || len(infos) != 1 {
		t.Fatalf("listing leaked companion: %+v %v", infos, err)
	}
	if _, err = h.manager.Get(a.Session); err == nil {
		t.Fatal("ordinary access to companion")
	}
}

func TestCompanionFailedResponseDoesNotAdvance(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	companionSource(t, s, "first")
	p := &fake{steps: []step{call("shell", `{"command":"evil"}`), companionReply}}
	if _, err := h.manager.Observe(context.Background(), s.Info().ID, p); err == nil {
		t.Fatal("accepted tool call")
	}
	if s.Info().Label != nil {
		t.Fatal("advanced on failed response")
	}
	if _, err := h.manager.Observe(context.Background(), s.Info().ID, p); err != nil {
		t.Fatal(err)
	}
}

func TestCompanionPendingPublicationSurvivesRestart(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	companionSource(t, s, "source")
	batch, err := s.companionBatch()
	if err != nil {
		t.Fatal(err)
	}
	p, err := h.manager.openCompanion(id)
	if err != nil {
		t.Fatal(err)
	}
	x, err := prepareCompanion(p, batch, nil)
	if err != nil {
		t.Fatal(err)
	}
	response, err := companionReply(context.Background(), llm.Request{}, companionStream{})
	if err != nil {
		t.Fatal(err)
	}
	x.Reply = response.Message
	x.Observation, err = validateCompanionProposal(s, batch, response.Message.Text)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.append(
		event.Event{Type: event.TypeCompanionExchange, CompanionExchange: &x},
	); err != nil {
		t.Fatal(err)
	}
	if err := p.close(); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	manager, err := NewManager(Deps{Dir: h.manager.deps.Dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = manager.Shutdown() }()
	label, err := manager.ObserveWith(context.Background(), id, func() (llm.Provider, error) {
		t.Fatal("pending publication requested inference")
		return nil, nil
	})
	if err != nil || label == nil || label.Through != batch.Through {
		t.Fatalf("recover pending: %+v %v", label, err)
	}
	// shutdown may discard a queued input; that lifecycle evidence is a new batch.
	followup, err := manager.Observe(context.Background(), id, &fake{steps: []step{companionReply}})
	if err != nil {
		t.Fatal(err)
	}
	if followup != nil {
		batch.Through = followup.Through
	}
	if label, err := manager.Observe(context.Background(), id, nil); err != nil || label != nil {
		t.Fatalf("repeated publication: %+v %v", label, err)
	}
	// root replay alone is enough; the separate journal is not sidebar authority.
	if err := manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	if err := manager.removeCompanion(id); err != nil {
		t.Fatal(err)
	}
	again, err := NewManager(Deps{Dir: manager.deps.Dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = again.Shutdown() }()
	infos, err := again.List()
	if err != nil || len(infos) != 1 || infos[0].Label == nil ||
		infos[0].Label.Through != batch.Through {
		t.Fatalf("unloaded projection: %+v %v", infos, err)
	}
	recovered, err := again.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	companionSource(t, recovered, "after missing companion journal")
	model := &fake{steps: []step{companionReply}}
	if _, err := again.Observe(context.Background(), id, model); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(model.request(0).Messages[0].Text, "Accepted sidebar state") {
		t.Fatal("replacement companion forgot accepted state")
	}
}

func TestCompanionConcurrencyAndBoundedBatches(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	for i := 0; i < 40; i++ {
		companionSource(t, s, strings.Repeat("x", 10000))
	}
	p := &fake{
		steps: []step{
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
			companionReply,
		},
	}
	var wg sync.WaitGroup
	errors := make(chan error, 12)
	for i := 0; i < 12; i++ {
		wg.Go(func() { _, err := h.manager.Observe(context.Background(), id, p); errors <- err })
	}
	wg.Wait()
	close(errors)
	for err := range errors {
		if err != nil {
			t.Fatal(err)
		}
	}
	var through uint64
	for _, r := range p.requests {
		var b companionBatch
		text := r.Messages[len(r.Messages)-1].Text
		if len(text) > companionBatchBytes {
			t.Fatal("oversized batch")
		}
		if err := json.Unmarshal([]byte(text), &b); err != nil {
			t.Fatal(err)
		}
		if b.Base != through || b.Through <= through {
			t.Fatal("nonconsecutive batches")
		}
		for _, source := range b.Sources {
			if !source.Truncated || !strings.Contains(source.Content, "explicitly truncated") {
				t.Fatal("silent truncation")
			}
		}
		through = b.Through
	}
	if s.Info().Label.Through != 41 {
		t.Fatalf("backlog not drained: %d", s.Info().Label.Through)
	}
}

func TestCompanionDurableContextBoundary(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	p := &fake{}
	for i := 0; i < 20; i++ {
		p.steps = append(p.steps, companionReply)
		companionSource(t, s, strings.Repeat("x", 10000))
		if _, err := h.manager.Observe(context.Background(), id, p); err != nil {
			t.Fatal(err)
		}
	}
	journal, err := h.manager.liveCompanion(id)
	if err != nil {
		t.Fatal(err)
	}
	if journal.state.CompanionContext == 0 || journal.state.CompanionGrounding == "" {
		t.Fatal("missing durable boundary")
	}
	r := companionRequest(journal, "")
	if !strings.Contains(r.Messages[0].Text, "Accepted sidebar state") {
		t.Fatal("not grounded")
	}
	size := 0
	for _, m := range r.Messages {
		size += len(m.Text)
	}
	if size > companionContextBytes+companionBatchBytes+16384 {
		t.Fatalf("unbounded context %d", size)
	}
}

func TestCompanionSourceOutcomesAndRejections(t *testing.T) {
	for _, failed := range []bool{false, true} {
		record := sourceRecord(
			event.Event{
				Seq:  3,
				Type: event.TypeMessage,
				Message: &event.Message{
					Message: llm.Message{Role: llm.Tool, Text: strings.Repeat("x", 10000)},
					Failed:  failed,
				},
			},
		)
		expected := "recorded tool success"
		if failed {
			expected = "recorded tool failure"
		}
		if record.Outcome != expected || !record.Truncated {
			t.Fatalf("outcome: %+v", record)
		}
	}
	h := newHarness(t)
	s := h.create(event.FullAccess)
	companionSource(t, s, "source")
	b, err := s.companionBatch()
	if err != nil {
		t.Fatal(err)
	}
	cases := []string{
		`{"label":{"title":"ok","state":"working"},"milestones":[{"id":"invented","seq":2,"title":"bad"}]}`,
		`{"label":{"title":"ok","state":"working"},"milestones":[{"seq":999,"title":"bad"}]}`,
		`{"label":{"title":"ok","state":"working"},"tools":["shell"]}`,
		`{"label":{"title":"ok","state":"working","through":99}}`,
	}
	for _, text := range cases {
		if _, err := validateCompanionProposal(s, b, text); err == nil {
			t.Fatalf("accepted %s", text)
		}
	}
}

func TestCompanionAcknowledgesStableIDsForAmendment(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	respond := func(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
		var batch companionBatch
		if err := json.Unmarshal([]byte(r.Messages[len(r.Messages)-1].Text), &batch); err != nil {
			t.Fatal(err)
		}
		milestone := event.Milestone{
			Seq:   batch.Sources[0].Seq,
			Title: "Release deployed to production",
		}
		if len(batch.Milestones) > 0 {
			milestone.ID = batch.Milestones[0].ID
			milestone.Title = "Release deployed to staging only"
		}
		// time is host-owned, and must not be present in model proposals.
		op := map[string]any{"seq": milestone.Seq, "title": milestone.Title}
		if milestone.ID != "" {
			op["id"] = milestone.ID
		}
		data, err := json.Marshal(
			map[string]any{
				"label":      event.Label{Title: "title", State: event.LabelWorking},
				"milestones": []any{op},
			},
		)
		if err != nil {
			t.Fatal(err)
		}
		return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: string(data)}}, nil
	}
	p := &fake{steps: []step{respond, respond}}
	companionSource(t, s, "reported production deployment")
	first, err := h.manager.Observe(context.Background(), id, p)
	if err != nil {
		t.Fatal(err)
	}
	companionSource(t, s, "correction: deployment target was staging, not production")
	second, err := h.manager.Observe(context.Background(), id, p)
	if err != nil {
		t.Fatal(err)
	}
	if len(second.Timeline) != 1 || second.Timeline[0].ID != first.Timeline[0].ID ||
		second.Timeline[0].Title != "Release deployed to staging only" {
		t.Fatalf("amendment: %+v", second)
	}
	if err := h.manager.Archive(context.Background(), id, "test", true, false); err != nil {
		t.Fatal(err)
	}
	if _, err := h.manager.Observe(context.Background(), id, p); !errors.Is(err, ErrClosed) {
		t.Fatalf("observed archive: %v", err)
	}
	if err := h.manager.Delete(context.Background(), id, false, false); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(h.manager.deps.Dir, "companions", event.CompanionID(id)+".jsonl")
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Fatalf("orphan journal: %v", err)
	}
}

func TestCompanionHeadersCannotBeExposedAsOrdinarySessions(t *testing.T) {
	h := newHarness(t)
	root := event.NewID()
	id := event.CompanionID(root)
	p, err := createPending(h.manager.path(id))
	if err != nil {
		t.Fatal(err)
	}
	if err := p.append(
		event.Event{
			Type:    event.TypeSession,
			Session: &event.Session{ID: id, Companion: &event.Companion{Root: root}},
		},
	); err != nil {
		t.Fatal(err)
	}
	if err := p.close(); err != nil {
		t.Fatal(err)
	}
	infos, err := h.manager.List()
	if err != nil || len(infos) != 0 {
		t.Fatalf("exposed companion: %+v %v", infos, err)
	}
	if _, err := h.manager.Get(id); !errors.Is(err, ErrNotFound) {
		t.Fatalf("ordinary load: %v", err)
	}
	parent := h.create(event.FullAccess)
	child := h.createChild(
		event.FullAccess,
		&event.Parent{Session: parent.Info().ID, Call: "child"},
	)
	if _, err := h.manager.Observe(context.Background(), child.Info().ID, &fake{}); err == nil {
		t.Fatal("observed child")
	}
	if _, err := h.manager.Observe(
		context.Background(),
		id,
		&fake{},
	); !errors.Is(
		err,
		ErrNotFound,
	) {
		t.Fatalf("recursive observer: %v", err)
	}
}

func TestCompanionAcceptsCapturedPrefixWhenSourceAdvances(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	companionSource(t, s, "first")
	started, release := make(chan struct{}), make(chan struct{})
	slow := func(ctx context.Context, r llm.Request, stream llm.Stream) (llm.Response, error) {
		close(started)
		select {
		case <-release:
			return companionReply(ctx, r, stream)
		case <-ctx.Done():
			return llm.Response{}, ctx.Err()
		}
	}
	p := &fake{steps: []step{slow, companionReply}}
	done := make(chan error, 1)
	go func() {
		label, err := h.manager.Observe(context.Background(), id, p)
		if err == nil && label.Through != 2 {
			err = fmt.Errorf("wrong captured cursor: %d", label.Through)
		}
		done <- err
	}()
	<-started
	companionSource(t, s, "arrived during inference")
	close(release)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	label, err := h.manager.Observe(context.Background(), id, p)
	if err != nil || label.Through != 3 {
		t.Fatalf("later source not consumed: %+v %v", label, err)
	}
}

func TestCompanionBriefingReplacesPriorEvidence(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	replies := []string{"Fixed the race. Review remains.", ""}
	provider := &fake{}
	for _, briefing := range replies {
		provider.steps = append(
			provider.steps,
			func(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
				if !strings.Contains(r.Instructions, "Replace any obsolete prior briefing") {
					t.Fatal("missing briefing instructions")
				}
				text, _ := json.Marshal(
					companionProposal{
						Label: event.Label{
							Title:    "Observed",
							Summary:  "Recorded progress",
							Briefing: briefing,
							State:    event.LabelWorking,
						},
					},
				)
				return llm.Response{
					Message: llm.Message{Role: llm.Assistant, Text: string(text)},
				}, nil
			},
		)
	}
	for index, want := range replies {
		companionSource(t, s, fmt.Sprintf("evidence %d", index))
		label, err := h.manager.Observe(t.Context(), s.Info().ID, provider)
		if err != nil || label.Briefing != want {
			t.Fatalf("label=%+v err=%v", label, err)
		}
		peek, err := h.manager.peek(s.Info().ID)
		if err != nil || peek.Label.Briefing != want {
			t.Fatalf("peek=%+v err=%v", peek, err)
		}
		if _, err := h.manager.Observe(t.Context(), s.Info().ID, provider); err != nil {
			t.Fatal(err)
		}
	}
	if len(provider.requests) != 2 {
		t.Fatal("unchanged refresh generated another briefing")
	}
}

func TestCompanionRejectsOversizedBriefing(t *testing.T) {
	label := event.Label{
		Title:    "Observed",
		State:    event.LabelWorking,
		Briefing: strings.Repeat("b", 1025),
	}
	if err := event.CheckObservationLabel(label); err == nil {
		t.Fatal("oversized briefing accepted")
	}
}
