package session

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func (s *Session) reportBug(
	ctx context.Context,
	input tool.BugReportInput,
) (event.BugStatus, error) {
	if err := input.Check(); err != nil {
		return event.BugStatus{}, err
	}
	call := tool.CallFrom(ctx)
	s.mu.Lock()
	if call.Session != s.state.Session.ID {
		s.mu.Unlock()
		return event.BugStatus{}, errors.New("bug reports belong to the current session")
	}
	if input.Action == "status" {
		r, ok := s.state.BugReport(input.ReportID)
		s.mu.Unlock()
		if !ok {
			return event.BugStatus{}, errors.New("report_id was not found in this session")
		}
		return r.Status(), nil
	}
	id := event.BugReportID(s.state.Session.ID, input.BugRequest)
	if r, ok := s.state.BugReport(id); ok {
		s.mu.Unlock()
		return r.Status(), nil
	}
	settings := s.state.Session.Settings
	s.mu.Unlock()
	if err := s.checkBugRuntime(settings); err != nil {
		return event.BugStatus{}, err
	}
	if err := ctx.Err(); err != nil {
		return event.BugStatus{}, err
	}
	s.mu.Lock()
	if r, ok := s.state.BugReport(id); ok {
		s.mu.Unlock()
		return r.Status(), nil
	}
	change := event.BugReportChange{
		Action:   "queue",
		ID:       id,
		Request:  &input.BugRequest,
		Settings: &settings,
		Turn:     call.Turn,
		Call:     call.ID,
		Through:  s.state.LastSeq,
		Build:    s.deps.Build,
	}
	err := s.appendLocked(event.Event{Type: event.TypeBugReport, BugReport: &change})
	r, _ := s.state.BugReport(id)
	source := s.state.Session.ID
	s.mu.Unlock()
	if err != nil {
		return event.BugStatus{}, err
	}
	s.deps.BugReportWake(source)
	return r.Status(), nil
}

func (s *Session) checkBugRuntime(settings event.Settings) error {
	if s.deps.Runtime == nil {
		return errors.New("bug investigation needs a native model provider")
	}
	runtime, err := s.deps.Runtime(settings)
	if err != nil {
		return errors.New("bug investigation provider is unavailable; check provider settings")
	}
	if _, ok := runtime.(agent.SideQuestioner); !ok {
		return errors.New("bug investigation needs a native model provider")
	}
	return nil
}

// NoteBugReport updates only a derived index after a durable source write.
func (m *Manager) NoteBugReport(source string) { m.bugSources.Store(source, true) }

// BugTarget names one pending report without exposing its private description.
type BugTarget struct{ Session, Report string }

// BugTargets discovers history once, then visits only sources with pending work.
func (m *Manager) BugTargets(ctx context.Context) ([]BugTarget, error) {
	if err := m.discoverBugReports(ctx); err != nil {
		return nil, err
	}
	var targets []BugTarget
	m.bugSources.Range(func(key, _ any) bool {
		if ctx.Err() != nil {
			return false
		}
		targets = append(targets, m.pendingBugs(key.(string))...)
		return true
	})
	return targets, ctx.Err()
}

func (m *Manager) pendingBugs(id string) []BugTarget {
	s, err := m.Get(id)
	if err != nil {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	var targets []BugTarget
	for _, r := range s.state.BugReports {
		if r.Pending() {
			targets = append(targets, BugTarget{Session: id, Report: r.ID})
		}
	}
	if len(targets) == 0 {
		m.bugSources.Delete(id)
	}
	return targets
}

func (m *Manager) discoverBugReports(ctx context.Context) error {
	m.bugIndexMu.Lock()
	defer m.bugIndexMu.Unlock()
	if m.bugIndexed {
		return nil
	}
	entries, err := os.ReadDir(m.deps.Dir)
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if err := ctx.Err(); err != nil {
			return err
		}
		if err := m.discoverBugFile(entry.Name()); err != nil {
			return err
		}
	}
	m.bugIndexed = true
	return nil
}

func (m *Manager) discoverBugFile(name string) error {
	id, ok := strings.CutSuffix(name, ".jsonl")
	if !ok || !event.ValidID(id) {
		return nil
	}
	found, err := hasBugReport(filepath.Join(m.deps.Dir, name))
	if err != nil {
		return err
	}
	if found {
		m.NoteBugReport(id)
	}
	return nil
}

func hasBugReport(path string) (bool, error) {
	file, err := os.Open(path)
	if err != nil {
		return false, err
	}
	defer func() { _ = file.Close() }()
	found := false
	err = completeLines(file, func(line []byte) {
		if string(lineType(line)) == event.TypeBugReport {
			found = true
		}
	})
	return found, err
}

// BugPublisher fixes issue transport outside the session package.
type BugPublisher interface {
	Find(context.Context, string) (string, error)
	Create(context.Context, string, string, string) (string, error)
	Candidates(context.Context, string) ([]event.BugIssueCandidate, error)
}

// InvestigateBug runs outside the source turn. The scheduler serializes calls.
func (m *Manager) InvestigateBug(
	ctx context.Context,
	target BugTarget,
	publisher BugPublisher,
	build string,
) error {
	s, err := m.Get(target.Session)
	if err != nil {
		return err
	}
	r, events, err := s.captureBug(target.Report)
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, 90*time.Second)
	defer cancel()
	if r.Phase == "queued" {
		r, err = m.prepareBugFinding(ctx, s, r, events, publisher)
		if err != nil {
			return err
		}
	}
	if r.Phase == "dismissed" || r.Phase == "submitted" {
		return nil
	}
	return publishBug(ctx, s, r, publisher, build)
}

func (m *Manager) prepareBugFinding(
	ctx context.Context,
	s *Session,
	r event.BugReport,
	events []event.Event,
	publisher BugPublisher,
) (event.BugReport, error) {
	candidates, err := publisher.Candidates(ctx, sanitizeBugText(r.Request.Summary))
	if err != nil {
		return r, s.failBug(
			r.ID,
			"cannot search existing ev issues; check server gh authentication",
		)
	}
	finding, err := m.investigateBug(ctx, r, events, candidates)
	if err != nil {
		return r, s.failBug(
			r.ID,
			"investigation failed; check the model provider and try again later",
		)
	}
	action := "ready"
	if finding.Disposition == "dismiss" {
		action = "dismissed"
	}
	if err := s.changeBug(
		event.BugReportChange{Action: action, ID: r.ID, Finding: &finding},
	); err != nil {
		return r, err
	}
	r.Finding = &finding
	r.Phase = action
	return r, nil
}

func (s *Session) captureBug(id string) (event.BugReport, []event.Event, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	r, ok := s.state.BugReport(id)
	if !ok {
		return r, nil, errors.New("unknown report")
	}
	if s.state.Delete != nil || s.broken != nil {
		return r, nil, errors.New("reporting session is unavailable")
	}
	if r.Through > uint64(len(s.events)) {
		return r, nil, errors.New("bug report boundary exceeds its journal")
	}
	events := append([]event.Event(nil), s.events[:r.Through]...)
	return r, events, nil
}

func (s *Session) changeBug(c event.BugReportChange) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.appendLocked(event.Event{Type: event.TypeBugReport, BugReport: &c})
}

func (s *Session) failBug(id, message string) error {
	if err := s.changeBug(
		event.BugReportChange{Action: "error", ID: id, Error: message},
	); err != nil {
		return err
	}
	return errors.New(message)
}

func (m *Manager) investigateBug(
	ctx context.Context,
	r event.BugReport,
	events []event.Event,
	candidates []event.BugIssueCandidate,
) (event.BugFinding, error) {
	p, err := m.openBugJournal(r.ID)
	if err != nil {
		return event.BugFinding{}, err
	}
	defer func() { _ = p.close() }()
	input, records := bugInput(r, events, candidates)
	if finding, ok := recordedBugFinding(p.state, records, candidates); ok {
		return finding, nil
	}
	if err := prepareBugJournal(p, r, input, events[0].Session.ID); err != nil {
		return event.BugFinding{}, err
	}
	runtime, err := m.deps.Runtime(r.Settings)
	if err != nil {
		return event.BugFinding{}, err
	}
	questioner, ok := runtime.(agent.SideQuestioner)
	if !ok {
		return event.BugFinding{}, errors.New(
			"bug investigation needs its captured native provider",
		)
	}
	response, err := questioner.SideQuestion(
		ctx,
		llm.Request{
			Session:       r.ID,
			CacheKey:      r.ID,
			Instructions:  bugInstructions,
			SingleAttempt: true,
			Messages:      []llm.Message{{Role: llm.User, Text: input}},
		},
	)
	if err != nil {
		return event.BugFinding{}, err
	}
	finding, err := parseBugFinding(response.Message, records, candidates)
	if err != nil {
		return event.BugFinding{}, err
	}
	response.Message.Replay = nil
	if err := p.append(
		event.Event{Type: event.TypeMessage, Message: &event.Message{Message: response.Message}},
	); err != nil {
		return event.BugFinding{}, err
	}
	if err := p.append(
		event.Event{
			Type:    event.TypeTurnEnd,
			TurnEnd: &event.TurnEnd{ID: p.state.Turn, Status: event.Done, Usage: response.Usage},
		},
	); err != nil {
		return event.BugFinding{}, err
	}
	return finding, nil
}

func (m *Manager) openBugJournal(id string) (*pendingJournal, error) {
	dir := filepath.Join(m.deps.Dir, "bug-reports")
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return nil, err
	}
	path := filepath.Join(dir, id+".jsonl")
	p, err := recoverPending(path)
	if errors.Is(err, os.ErrNotExist) {
		return createPending(path)
	}
	return p, err
}

func prepareBugJournal(p *pendingJournal, r event.BugReport, input, source string) error {
	if p.state.LastSeq == 0 {
		if err := p.append(
			event.Event{
				Type: event.TypeSession,
				Session: &event.Session{
					ID:       r.ID,
					Settings: r.Settings,
					Routine: &event.RoutineRun{
						ID:     r.ID,
						Name:   "Bug investigation",
						Source: &event.WorkflowSource{Kind: "bug-report", ID: source},
					},
				},
			},
		); err != nil {
			return err
		}
	}
	if p.state.Turn != "" {
		if err := p.append(
			event.Event{
				Type:    event.TypeTurnEnd,
				TurnEnd: &event.TurnEnd{ID: p.state.Turn, Status: event.Interrupted},
			},
		); err != nil {
			return err
		}
	}
	turn := event.NewID()
	if err := p.append(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turn}},
	); err != nil {
		return err
	}
	return p.append(
		event.Event{
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.User, Text: input}},
		},
	)
}

func recordedBugFinding(
	state event.State,
	records []bugSource,
	candidates []event.BugIssueCandidate,
) (event.BugFinding, bool) {
	if state.Ended == nil || state.Ended.Status != event.Done || len(state.Messages) == 0 {
		return event.BugFinding{}, false
	}
	finding, err := parseBugFinding(
		state.Messages[len(state.Messages)-1].Message,
		records,
		candidates,
	)
	return finding, err == nil
}

func publishBug(
	ctx context.Context,
	s *Session,
	r event.BugReport,
	publisher BugPublisher,
	build string,
) error {
	if r.Finding.Disposition == "duplicate" {
		return linkBugDuplicate(s, r)
	}
	if r.Phase == "publishing" {
		return reconcileBug(ctx, s, r, publisher)
	}
	if err := s.changeBug(event.BugReportChange{Action: "publishing", ID: r.ID}); err != nil {
		return err
	}
	title, body := bugIssue(r, s.Info().ID, build)
	url, err := publisher.Create(ctx, r.ID, title, body)
	if err != nil {
		return s.failBug(
			r.ID,
			"publication outcome is uncertain; checking the report marker will continue without creating another issue",
		)
	}
	return s.changeBug(event.BugReportChange{Action: "submitted", ID: r.ID, URL: url})
}

func linkBugDuplicate(s *Session, r event.BugReport) error {
	if r.Phase == "ready" {
		if err := s.changeBug(event.BugReportChange{Action: "publishing", ID: r.ID}); err != nil {
			return err
		}
	}
	return s.changeBug(
		event.BugReportChange{
			Action: "submitted",
			ID:     r.ID,
			URL:    fmt.Sprintf("https://github.com/cirocosta/ev/issues/%d", r.Finding.Duplicate),
		},
	)
}

func reconcileBug(
	ctx context.Context,
	s *Session,
	r event.BugReport,
	publisher BugPublisher,
) error {
	url, err := publisher.Find(ctx, r.ID)
	if err != nil {
		return s.failBug(
			r.ID,
			"cannot check GitHub for this report; check server gh authentication",
		)
	}
	if url == "" {
		return s.failBug(
			r.ID,
			"publication outcome is uncertain; checking the report marker will continue without creating another issue",
		)
	}
	return s.changeBug(event.BugReportChange{Action: "submitted", ID: r.ID, URL: url})
}
