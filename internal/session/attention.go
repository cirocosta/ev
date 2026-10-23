package session

import (
	"encoding/json"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/tool"
)

type attentionMail struct {
	ID      string               `json:"id"`
	From    event.SessionAddress `json:"from"`
	Preview string               `json:"preview"`
}

type childAttention struct {
	event.SessionAddress
	Status          string `json:"status"`
	Delivered       bool   `json:"result_delivered"`
	Paused          bool   `json:"delivery_paused"`
	Approval        bool   `json:"approval"`
	Question        bool   `json:"question"`
	ObservationOnly bool   `json:"observation_only"`
}

type shellAttention struct {
	ID       string `json:"id"`
	Command  string `json:"command"`
	Running  bool   `json:"running"`
	ExitCode *int   `json:"exit_code,omitempty"`
}

type attentionView struct {
	Approval        *PendingApproval `json:"approval,omitzero"`
	Question        *event.Question  `json:"question,omitzero"`
	Mail            []attentionMail  `json:"pending_mail"`
	Children        []childAttention `json:"children"`
	Shells          []shellAttention `json:"shells"`
	MailOmitted     int              `json:"mail_omitted"`
	ChildrenOmitted int              `json:"children_omitted"`
	ShellsOmitted   int              `json:"shells_omitted"`
	Note            string           `json:"note"`
}

// attention is a non-consuming projection, not a second obligations database.
func (s *Session) attention() attentionView {
	info := s.Info()
	s.mu.Lock()
	children := append([]event.DelegationState(nil), s.state.Delegations...)
	mail, mailOmitted := pendingMail(s.state.Inbox)
	s.mu.Unlock()
	out := attentionView{
		Approval:    info.Approval,
		Question:    attentionQuestion(info.Question),
		Mail:        mail,
		MailOmitted: mailOmitted,
		Note:        "non-consuming; shell completion is not output inspection; remote child status is the parent's last observation",
	}
	if out.Approval != nil {
		out.Approval.Effect = tool.CapAt(out.Approval.Effect, 1024)
		out.Approval.Hint = tool.CapAt(out.Approval.Hint, 256)
	}
	childStart := max(0, len(children)-20)
	out.Children, out.ChildrenOmitted = attentionPage(s.childAttention(children[childStart:]))
	out.ChildrenOmitted += childStart
	out.Shells, out.ShellsOmitted = attentionPage(s.shellAttention())
	return out
}

func attentionQuestion(question *event.Question) *event.Question {
	if question == nil {
		return nil
	}
	out := &event.Question{ID: question.ID, CallID: question.CallID}
	for _, q := range question.Questions {
		out.Questions = append(out.Questions, event.Query{Question: tool.CapAt(q.Question, 512)})
	}
	return out
}

func pendingMail(inbox []event.MailState) ([]attentionMail, int) {
	var mail []attentionMail
	for _, pending := range inbox {
		if !pending.Delivered {
			mail = append(
				mail,
				attentionMail{pending.ID, pending.From, tool.CapAt(pending.Text, 256)},
			)
		}
	}
	return attentionPage(mail)
}

func attentionPage[T any](items []T) ([]T, int) {
	bytes, count := 0, 0
	for _, item := range items {
		data, _ := json.Marshal(item)
		if count == 20 || bytes+len(data) > 12<<10 {
			break
		}
		bytes += len(data)
		count++
	}
	return items[:count], len(items) - count
}

func (s *Session) shellAttention() []shellAttention {
	var out []shellAttention
	for _, process := range s.shells.List() {
		out = append(
			out,
			shellAttention{
				process.ID,
				tool.CapAt(process.Command, 512),
				process.Running,
				process.ExitCode,
			},
		)
	}
	return out
}

func (s *Session) childAttention(children []event.DelegationState) []childAttention {
	var states []childAttention
	for _, d := range children {
		at := childAttention{
			SessionAddress:  event.SessionAddress{Machine: d.Machine, Session: d.Child},
			Status:          d.Status,
			Delivered:       d.Delivered,
			Paused:          d.Paused,
			ObservationOnly: true,
		}
		if d.Machine == "" || d.Machine == s.deps.machine() {
			if child, err := s.deps.manager.Describe(d.Child); err == nil {
				at.Status, at.Approval, at.Question = child.Status, child.Approval != nil, child.Question != nil
				at.ObservationOnly = false
			}
		}
		states = append(states, at)
	}
	return states
}
