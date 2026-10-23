package session

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

const bugArgs = `{"summary":"ev dropped a tool result","expected":"Keep the returned output","actual":"Tool output disappeared","details":"PRIVATE REPORT CONTENT"}`

func setupBug(t *testing.T, investigation step) (*harness, *Session, event.BugReport) {
	t.Helper()
	source := func(ctx context.Context, r llm.Request, stream llm.Stream) (llm.Response, error) {
		response, _ := call("report_bug", bugArgs)(ctx, r, stream)
		response.Message.Text = "Observed ev dropped output after a successful tool call."
		return response, nil
	}
	h := newHarness(t, source, say("Continuing the requested work."), investigation)
	h.manager.deps.BugReportWake = h.manager.NoteBugReport
	h.manager.deps.Build = "report-build"
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "Investigate unexpected ev behavior")
	end := await(t, sub, event.TypeTurnEnd)
	if end.TurnEnd.Status != event.Done {
		t.Fatalf("source turn failed: %+v", end.TurnEnd)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.BugReports) != 1 {
		t.Fatalf("reports=%+v", s.state.BugReports)
	}
	return h, s, s.state.BugReports[0]
}

func bugAnswer(disposition string, duplicate int) step {
	return func(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
		if len(r.Tools) != 0 || !strings.Contains(r.Instructions, "tool-free diagnosis") {
			return llm.Response{}, errors.New("investigator received tools or wrong policy")
		}
		var input struct {
			Sources []bugSource `json:"sources"`
		}
		if err := json.Unmarshal([]byte(r.Messages[0].Text), &input); err != nil {
			return llm.Response{}, err
		}
		var evidence []event.BugEvidence
		for _, source := range input.Sources {
			if strings.Contains(source.Text, "Observed ev dropped") {
				evidence = []event.BugEvidence{
					{Seq: source.Seq, Quote: "Observed ev dropped output"},
				}
			}
		}
		finding := event.BugFinding{
			Disposition: disposition,
			Duplicate:   duplicate,
			Title:       "tool: output disappears",
			Summary:     "A recorded ev tool result was missing.",
			Expected:    "Tool output remains available.",
			Actual:      "The source records output disappearing.",
			Notes:       "No live reproduction was performed.",
			Evidence:    evidence,
		}
		data, _ := json.Marshal(finding)
		return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: string(data)}}, nil
	}
}

type bugPublisher struct {
	creates    int
	found      string
	body       string
	createErr  error
	candidates []event.BugIssueCandidate
}

func (p *bugPublisher) Candidates(context.Context, string) ([]event.BugIssueCandidate, error) {
	return p.candidates, nil
}
func (p *bugPublisher) Find(context.Context, string) (string, error) { return p.found, nil }
func (p *bugPublisher) Create(_ context.Context, _ string, _ string, body string) (string, error) {
	p.creates++
	p.body = body
	return "https://github.com/cirocosta/ev/issues/123", p.createErr
}

func TestBugReportQueuesThenInvestigatesPublishesAndRecovers(t *testing.T) {
	h, s, r := setupBug(t, bugAnswer("report", 0))
	if len(h.model.requests) != 2 {
		t.Fatal("report ran model work before returning")
	}
	ctx := tool.WithCall(t.Context(), tool.Call{Session: s.Info().ID})
	status, err := s.reportBug(ctx, tool.BugReportInput{BugRequest: r.Request})
	if err != nil || status.ReportID != r.ID || status.Status != "queued" {
		t.Fatalf("dedupe=%+v %v", status, err)
	}
	publisher := &bugPublisher{}
	if err := h.manager.InvestigateBug(
		t.Context(),
		BugTarget{Session: s.Info().ID, Report: r.ID},
		publisher,
		"investigator-build",
	); err != nil {
		t.Fatal(err)
	}
	status, err = s.reportBug(ctx, tool.BugReportInput{Action: "status", ReportID: r.ID})
	if err != nil || status.Status != "submitted" || status.IssueURL == "" ||
		publisher.creates != 1 {
		t.Fatalf("status=%+v creates=%d err=%v", status, publisher.creates, err)
	}
	for _, want := range []string{"report-build", "investigator-build", "No live reproduction", r.ID, "Source event"} {
		if !strings.Contains(publisher.body, want) {
			t.Errorf("missing issue content %q", want)
		}
	}
	if strings.Contains(publisher.body, "PRIVATE REPORT CONTENT") {
		t.Fatal("published raw report")
	}
	if targets, err := h.manager.BugTargets(t.Context()); err != nil || len(targets) != 0 {
		t.Fatalf("targets=%+v err=%v", targets, err)
	}
	dir := h.manager.deps.Dir
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	manager, err := NewManager(
		Deps{Dir: dir, Runtime: native(h.model, 100000), BugReportWake: func(string) {}},
	)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = manager.Shutdown() }()
	recovered, err := manager.Get(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	recovered.mu.Lock()
	state, ok := recovered.state.BugReport(r.ID)
	recovered.mu.Unlock()
	if !ok || state.Status().Status != "submitted" {
		t.Fatalf("recovered=%+v", state)
	}
}

func TestBugReportUncertainPublicationReconcilesWithoutRecreation(t *testing.T) {
	h, s, r := setupBug(t, bugAnswer("report", 0))
	p := &bugPublisher{createErr: errors.New("lost response")}
	target := BugTarget{Session: s.Info().ID, Report: r.ID}
	if err := h.manager.InvestigateBug(t.Context(), target, p, "build"); err == nil {
		t.Fatal("publication did not fail")
	}
	if err := h.manager.InvestigateBug(
		t.Context(),
		target,
		p,
		"build",
	); err == nil ||
		p.creates != 1 {
		t.Fatalf("retried uncertain create: creates=%d err=%v", p.creates, err)
	}
	p.found = "https://github.com/cirocosta/ev/issues/123"
	if err := h.manager.InvestigateBug(
		t.Context(),
		target,
		p,
		"build",
	); err != nil ||
		p.creates != 1 {
		t.Fatalf("reconciliation failed: creates=%d err=%v", p.creates, err)
	}
	if len(h.model.requests) != 3 {
		t.Fatal("recovery repeated inference")
	}
}

func TestBugReportDismissesAndLinksSemanticDuplicates(t *testing.T) {
	for _, disposition := range []string{"dismiss", "duplicate"} {
		t.Run(disposition, func(t *testing.T) {
			duplicate := 0
			if disposition == "duplicate" {
				duplicate = 42
			}
			h, s, r := setupBug(t, bugAnswer(disposition, duplicate))
			p := &bugPublisher{
				candidates: []event.BugIssueCandidate{{Number: 42, Title: "existing output bug"}},
			}
			if err := h.manager.InvestigateBug(
				t.Context(),
				BugTarget{Session: s.Info().ID, Report: r.ID},
				p,
				"build",
			); err != nil {
				t.Fatal(err)
			}
			s.mu.Lock()
			report, _ := s.state.BugReport(r.ID)
			s.mu.Unlock()
			if p.creates != 0 || report.Pending() {
				t.Fatalf("report=%+v creates=%d", report, p.creates)
			}
			if disposition == "duplicate" &&
				report.URL != "https://github.com/cirocosta/ev/issues/42" {
				t.Fatalf("url=%s", report.URL)
			}
		})
	}
}

func TestBugEvidenceRejectsFabricatedCitationsAndUnfetchedDuplicate(t *testing.T) {
	good := event.BugFinding{
		Disposition: "report",
		Title:       "bug",
		Summary:     "bug",
		Expected:    "e",
		Actual:      "a",
		Evidence:    []event.BugEvidence{{Seq: 4, Quote: "actual"}},
	}
	for _, mutate := range []func(*event.BugFinding){func(f *event.BugFinding) { f.Evidence[0].Seq = 5 }, func(f *event.BugFinding) { f.Evidence[0].Quote = "invented" }, func(f *event.BugFinding) { f.Disposition = "duplicate"; f.Duplicate = 999 }} {
		f := good
		f.Evidence = append([]event.BugEvidence(nil), good.Evidence...)
		mutate(&f)
		data, _ := json.Marshal(f)
		if _, err := parseBugFinding(
			llm.Message{Role: llm.Assistant, Text: string(data)},
			[]bugSource{{Seq: 4, Text: "actual"}},
			nil,
		); err == nil {
			t.Fatal("accepted fabricated finding")
		}
	}
	for _, text := range []string{"Authorization: Bearer secret-value", "api_key=secret-value", "github_pat_abcdefghijklmnopqrstuv", "/Users/private/project", "-----BEGIN PRIVATE KEY-----\nprivate material\n-----END PRIVATE KEY-----"} {
		if sanitized := sanitizeBugText(text); sanitized == text {
			t.Fatalf("not redacted: %s", text)
		}
	}
}

func TestBugTargetIndexRetainsConcurrentQueueWrites(t *testing.T) {
	h, s, r := setupBug(t, bugAnswer("dismiss", 0))
	if err := h.manager.InvestigateBug(
		t.Context(),
		BugTarget{Session: s.Info().ID, Report: r.ID},
		&bugPublisher{},
		"build",
	); err != nil {
		t.Fatal(err)
	}
	for i := 0; i < 24; i++ {
		h.manager.NoteBugReport(s.Info().ID)
		var group sync.WaitGroup
		group.Add(1)
		go func() { defer group.Done(); _, _ = h.manager.BugTargets(t.Context()) }()
		turn := event.NewID()
		s.mu.Lock()
		err := s.appendLocked(
			event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turn}},
		)
		s.mu.Unlock()
		if err != nil {
			t.Fatal(err)
		}
		request := r.Request
		request.Details = fmt.Sprintf("distinct report %d", i)
		ctx := tool.WithCall(
			t.Context(),
			tool.Call{Session: s.Info().ID, Turn: turn, ID: "queue-call"},
		)
		status, err := s.reportBug(ctx, tool.BugReportInput{BugRequest: request})
		if err != nil {
			t.Fatal(err)
		}
		group.Wait()
		if _, ok := h.manager.bugSources.Load(s.Info().ID); !ok {
			t.Fatal("durable pending queue lost from derived index")
		}
		if err := s.changeBug(
			event.BugReportChange{
				Action: "dismissed",
				ID:     status.ReportID,
				Finding: &event.BugFinding{
					Disposition: "dismiss",
					Summary:     "No ev bug demonstrated.",
				},
			},
		); err != nil {
			t.Fatal(err)
		}
		s.mu.Lock()
		err = s.appendLocked(
			event.Event{
				Type:    event.TypeTurnEnd,
				TurnEnd: &event.TurnEnd{ID: turn, Status: event.Done},
			},
		)
		s.mu.Unlock()
		if err != nil {
			t.Fatal(err)
		}
	}
}

func restartBugManager(t *testing.T, h *harness) *Manager {
	t.Helper()
	dir := h.manager.deps.Dir
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	manager, err := NewManager(
		Deps{
			Dir:           dir,
			Runtime:       native(h.model, 100000),
			BugReportWake: func(string) {},
			Build:         "restarted-build",
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	return manager
}

func TestBugPendingQueueIsDiscoveredAfterActualRestart(t *testing.T) {
	h, s, r := setupBug(t, bugAnswer("report", 0))
	manager := restartBugManager(t, h)
	targets, err := manager.BugTargets(t.Context())
	if err != nil || len(targets) != 1 || targets[0].Session != s.Info().ID ||
		targets[0].Report != r.ID {
		t.Fatalf("targets=%+v error=%v", targets, err)
	}
	p := &bugPublisher{}
	if err := manager.InvestigateBug(t.Context(), targets[0], p, "new-build"); err != nil {
		t.Fatal(err)
	}
	if p.creates != 1 || len(h.model.requests) != 3 {
		t.Fatalf("creates=%d model requests=%d", p.creates, len(h.model.requests))
	}
}

func TestBugPublishingReconcilesAfterActualRestart(t *testing.T) {
	h, s, r := setupBug(t, bugAnswer("report", 0))
	p := &bugPublisher{createErr: errors.New("response lost")}
	target := BugTarget{Session: s.Info().ID, Report: r.ID}
	if err := h.manager.InvestigateBug(t.Context(), target, p, "build"); err == nil {
		t.Fatal("create did not fail")
	}
	manager := restartBugManager(t, h)
	targets, err := manager.BugTargets(t.Context())
	if err != nil || len(targets) != 1 {
		t.Fatalf("targets=%+v error=%v", targets, err)
	}
	if err := manager.InvestigateBug(t.Context(), targets[0], p, "new-build"); err == nil {
		t.Fatal("uncertain mutation was assumed absent")
	}
	p.found = "https://github.com/cirocosta/ev/issues/123"
	if err := manager.InvestigateBug(t.Context(), targets[0], p, "new-build"); err != nil {
		t.Fatal(err)
	}
	if p.creates != 1 || len(h.model.requests) != 3 {
		t.Fatalf(
			"restarted work repeated create/inference: creates=%d model requests=%d",
			p.creates,
			len(h.model.requests),
		)
	}
}

func TestBugStatusCannotReadAnotherSession(t *testing.T) {
	h, s, r := setupBug(t, bugAnswer("report", 0))
	other := h.create(event.FullAccess)
	own := tool.WithCall(t.Context(), tool.Call{Session: other.Info().ID})
	if _, err := other.reportBug(
		own,
		tool.BugReportInput{Action: "status", ReportID: r.ID},
	); err == nil {
		t.Fatal("other session read a report")
	}
	if _, err := s.reportBug(
		own,
		tool.BugReportInput{Action: "status", ReportID: r.ID},
	); err == nil {
		t.Fatal("caller selected another source session")
	}
}

func TestBugInvestigationCancellationLeavesRecoverableQueue(t *testing.T) {
	started := make(chan struct{})
	hold := func(ctx context.Context, _ llm.Request, _ llm.Stream) (llm.Response, error) {
		close(started)
		<-ctx.Done()
		return llm.Response{}, ctx.Err()
	}
	h, s, r := setupBug(t, hold)
	p := &bugPublisher{}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan error, 1)
	go func() {
		done <- h.manager.InvestigateBug(ctx, BugTarget{Session: s.Info().ID, Report: r.ID}, p, "build")
	}()
	<-started
	cancel()
	if err := <-done; err == nil {
		t.Fatal("canceled investigation succeeded")
	}
	s.mu.Lock()
	report, _ := s.state.BugReport(r.ID)
	s.mu.Unlock()
	if report.Phase != "queued" || report.Error == "" || p.creates != 0 {
		t.Fatalf("report=%+v creates=%d", report, p.creates)
	}
}

func TestBugProgressKeepsClosedSessionListingConsistent(t *testing.T) {
	h, s, r := setupBug(t, bugAnswer("report", 0))
	if err := s.Close("a"); err != nil {
		t.Fatal(err)
	}
	before := s.Info()
	if err := h.manager.InvestigateBug(
		t.Context(),
		BugTarget{Session: before.ID, Report: r.ID},
		&bugPublisher{},
		"build",
	); err != nil {
		t.Fatal(err)
	}
	loaded := s.Info()
	stored, err := h.manager.peek(before.ID)
	if err != nil {
		t.Fatal(err)
	}
	if loaded.Status != StatusClosed || stored.Status != StatusClosed ||
		!loaded.Updated.Equal(stored.Updated) ||
		!loaded.Updated.Equal(before.Updated) {
		t.Fatalf("before=%+v loaded=%+v stored=%+v", before, loaded, stored)
	}
}
