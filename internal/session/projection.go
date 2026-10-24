package session

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"io/fs"
	"slices"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// passiveEvents captures a finite log boundary without acquiring a writer or
// running recovery. A torn tail remains untouched.
func (m *Manager) passiveEvents(ctx context.Context, id string) ([]event.Event, bool, error) {
	if !event.ValidID(id) {
		return nil, false, ErrNotFound
	}
	m.mu.Lock()
	s := m.sessions[id]
	m.mu.Unlock()
	if s != nil {
		s.mu.Lock()
		defer s.mu.Unlock()
		return slices.Clone(s.committedEventsLocked()), true, ctx.Err()
	}
	file, err := openReadLog(m.path(id))
	if errors.Is(err, fs.ErrNotExist) {
		err = ErrNotFound
	}
	if err != nil {
		return nil, false, err
	}
	defer func() { _ = file.Close() }()
	stat, err := file.Stat()
	if err != nil {
		return nil, false, err
	}
	if stat.Size() > maxLogBytes+endingHeadroom {
		return nil, false, errors.New("session journal exceeds its bounded size")
	}
	if err := ctx.Err(); err != nil {
		return nil, false, err
	}
	events, _, err := readEvents(io.LimitReader(file, stat.Size()))
	return events, false, err
}

// QuerySession serves account-authenticated requests. Native-tool authorization
// is enforced at the sending session, before these transport operations.
func (m *Manager) QuerySession(
	ctx context.Context,
	q tool.SessionQuery,
) (tool.SessionReply, error) {
	out := tool.SessionReply{Machine: m.deps.machine()}
	if q.Target.Via != "" && q.Target.Machine != out.Machine {
		return out, errors.New(
			"session route now reaches a different machine; resolve and authorize the new identity",
		)
	}
	if q.Limit < 0 || q.Limit > 20 || len(q.Target.Machine) > 255 {
		return out, errors.New("session query exceeds bounds")
	}
	if err := ctx.Err(); err != nil {
		return out, err
	}
	switch q.Action {
	case "identify":
		return out, nil
	case "list":
		return m.peerList(q, out)
	case "describe", "read":
		return m.readPeer(ctx, q, out)
	case "receipt":
		return m.readReceipt(ctx, q, out)
	case "send":
		if q.Mail == nil || q.Target.Session != q.Mail.To.Session {
			return out, errors.New("send requires a matching recipient envelope")
		}
		receipt, err := m.receiveMail(*q.Mail)
		out.Receipt = &receipt
		return out, err
	default:
		return out, errors.New("unknown session query")
	}
}

func (m *Manager) readPeer(
	ctx context.Context,
	q tool.SessionQuery,
	out tool.SessionReply,
) (tool.SessionReply, error) {
	events, loaded, err := m.passiveEvents(ctx, q.Target.Session)
	if err != nil {
		return out, err
	}
	info, err := m.Describe(q.Target.Session)
	if err != nil {
		return out, err
	}
	out.Sessions = []tool.PeerSession{peerSummary(info, loaded, events, out.Machine)}
	if q.Action == "read" {
		out.Sessions[0].Children = nil
		out.Records, out.NextAfter, out.More = projectRecords(
			events,
			q.After,
			pageLimit(q.Limit),
			out.Sessions[0].SessionAddress,
		)
	}
	return out, nil
}

func pageLimit(limit int) int {
	if limit == 0 {
		return 10
	}
	return limit
}

func (m *Manager) peerList(q tool.SessionQuery, out tool.SessionReply) (tool.SessionReply, error) {
	infos, err := m.List()
	if err != nil {
		return out, err
	}
	// stable identity order makes the offset independent of activity updates.
	slices.SortFunc(infos, func(a, b Info) int { return compareID(a.ID, b.ID) })
	start := min(q.After, uint64(len(infos)))
	end := min(start+uint64(pageLimit(q.Limit)), uint64(len(infos)))
	bytes := 0
	for _, info := range infos[start:end] {
		m.mu.Lock()
		loaded := m.sessions[info.ID] != nil
		m.mu.Unlock()
		peer := peerSummary(info, loaded, nil, out.Machine)
		data, _ := json.Marshal(peer)
		if bytes+len(data) > 32<<10 {
			end = start + uint64(len(out.Sessions))
			break
		}
		bytes += len(data)
		out.Sessions = append(out.Sessions, peer)
	}
	out.NextAfter, out.More = end, end < uint64(len(infos))
	return out, nil
}

func compareID(a, b string) int {
	if a < b {
		return -1
	}
	if a > b {
		return 1
	}
	return 0
}

func peerSummary(info Info, loaded bool, events []event.Event, machine string) tool.PeerSession {
	out := tool.PeerSession{
		SessionAddress: event.SessionAddress{Machine: machine, Session: info.ID},
		Title: tool.CapAt(
			info.Title,
			512,
		),
		Cwd:      tool.CapAt(info.Cwd, 2048),
		Status:   info.Status,
		Loaded:   loaded,
		Parent:   info.Parent,
		Approval: info.Approval != nil,
		Question: info.Question != nil,
	}
	for _, e := range events {
		out.LastSeq = e.Seq
		if d := e.Delegation; d != nil && d.Action == "start" {
			out.Children = append(
				out.Children,
				tool.PeerChild{Session: d.Child, Call: d.Call, Machine: d.Machine},
			)
		}
	}
	if len(out.Children) > 64 {
		out.Children = out.Children[len(out.Children)-64:]
	}
	return out
}

func projectRecords(
	events []event.Event,
	after uint64,
	limit int,
	address event.SessionAddress,
) ([]tool.PublicRecord, uint64, bool) {
	var records []tool.PublicRecord
	next, bytes := after, 0
	names := make(map[string]string)
	for _, e := range events {
		rememberToolNames(e.Message, names)
		if e.Seq <= after {
			continue
		}
		record, ok := publicRecord(e, address, names)
		encoded, _ := json.Marshal(record)
		if ok && (len(records) == limit || bytes+len(encoded) > 32<<10) {
			return records, next, true
		}
		next = e.Seq
		if ok {
			records = append(records, record)
			bytes += len(encoded)
		}
	}
	return records, next, false
}

func messageOrigin(m *event.Message) string {
	switch {
	case m.Mail != "":
		return "peer"
	case m.Delegation != "":
		return "child_result"
	case m.Memory != nil:
		return "memory"
	case m.Skill != "":
		return "skill"
	case m.Planning:
		return "planning"
	case m.Voice:
		return "voice"
	case m.Input != "":
		return "human"
	default:
		return m.Role
	}
}

func publicRecord(
	e event.Event,
	address event.SessionAddress,
	names map[string]string,
) (tool.PublicRecord, bool) {
	m := e.Message
	if m == nil || (m.Role != llm.User && m.Role != llm.Assistant && m.Role != llm.Tool) {
		return tool.PublicRecord{}, false
	}
	// No provider replay, raw Facts, tool arguments, images or session headers.
	r := tool.PublicRecord{
		Ref:       event.EvidenceRef{SessionAddress: address, Seq: e.Seq},
		Time:      e.Time,
		Role:      m.Role,
		Origin:    messageOrigin(m),
		Tool:      tool.CapAt(names[m.ToolCallID], 128),
		Text:      tool.CapAt(m.Text, 4096),
		Failed:    m.Failed,
		Truncated: len(m.Text) > 4096,
	}
	if r.Text == "" && len(m.ToolCalls) > 0 {
		for _, c := range m.ToolCalls {
			r.Text += "tool: " + c.Name + "\n"
		}
		r.Text = tool.CapAt(r.Text, 4096)
	}
	data, _ := json.Marshal(r)
	r.Ref.Digest = event.Digest(data)
	return r, true
}

func rememberToolNames(message *event.Message, names map[string]string) {
	if message == nil {
		return
	}
	for _, call := range message.ToolCalls {
		names[call.ID] = call.Name
	}
}
