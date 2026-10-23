package session

import (
	"context"
	"errors"
	"fmt"
	"os"
	"slices"
	"strings"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func (d *Deps) machine() string {
	if d.Machine != "" {
		return d.Machine
	}
	name, _ := os.Hostname()
	name, _, _ = strings.Cut(strings.ToLower(name), ".")
	return name
}

func (s *Session) sessionTool(ctx context.Context, r tool.SessionRequest) (any, error) {
	if err := r.Check(); err != nil {
		return nil, err
	}
	call := tool.CallFrom(ctx)
	s.mu.Lock()
	valid := call.Session == s.state.Session.ID && call.Turn == s.state.Turn && call.Turn != ""
	s.mu.Unlock()
	if !valid {
		return nil, errors.New("session tools belong to the current running turn")
	}
	switch r.Action {
	case "self":
		return s.harnessIdentity(), nil
	case "attention":
		return s.attention(), nil
	case "context":
		return s.inspectContext(r)
	case "list":
		return s.listPeers(ctx, r)
	case "read":
		to := event.SessionAddress{Via: r.Via, Machine: r.Machine, Session: r.Session}
		peer, err := s.describePeer(ctx, to)
		if err != nil {
			return nil, err
		}
		if err := s.authorizePeer(ctx, "read", peer, "public records", false); err != nil {
			return nil, err
		}
		return s.peerQuery(
			ctx,
			tool.SessionQuery{
				Action: "read",
				Target: peer.SessionAddress,
				After:  r.After,
				Limit:  r.Limit,
			},
		)
	case "send":
		return s.sendPeers(ctx, r)
	default:
		return nil, errors.New("unknown session tool")
	}
}

func (s *Session) peerQuery(ctx context.Context, q tool.SessionQuery) (tool.SessionReply, error) {
	if q.Target.Via == "" &&
		(q.Target.Machine == "" || strings.EqualFold(q.Target.Machine, s.deps.machine())) {
		return s.deps.manager.QuerySession(ctx, q)
	}
	if s.deps.Sessions == nil {
		return tool.SessionReply{}, errors.New(
			"remote session tools are unavailable; select this machine or configure machine discovery",
		)
	}
	return s.deps.Sessions.QuerySession(ctx, q)
}

func (s *Session) describePeer(
	ctx context.Context,
	to event.SessionAddress,
) (tool.PeerSession, error) {
	out, err := s.peerQuery(ctx, tool.SessionQuery{Action: "describe", Target: to})
	if err != nil {
		return tool.PeerSession{}, err
	}
	if len(out.Sessions) != 1 || out.Sessions[0].Session != to.Session ||
		(to.Via != "" && out.Sessions[0].Machine != to.Machine) {
		return tool.PeerSession{}, errors.New("target returned an inconsistent session identity")
	}
	return out.Sessions[0], nil
}

// treeRoot verifies both ends of the only supported delegation depth. A fork,
// matching cwd, or unverified parent claim never establishes native-tool access.
func (s *Session) treeRoot(
	ctx context.Context,
	child tool.PeerSession,
) (event.SessionAddress, error) {
	if child.Parent == nil {
		return child.SessionAddress, nil
	}
	parentMachine := child.Parent.Machine
	if parentMachine == "" {
		parentMachine = child.Machine
	}
	parent, err := s.describePeer(
		ctx,
		event.SessionAddress{Machine: parentMachine, Session: child.Parent.Session},
	)
	if err != nil {
		return event.SessionAddress{}, err
	}
	if parent.Parent != nil {
		return event.SessionAddress{}, errors.New("nested task tree is not supported")
	}
	for _, edge := range parent.Children {
		machine := edge.Machine
		if machine == "" {
			machine = parent.Machine
		}
		if edge.Session == child.Session && edge.Call == child.Parent.Call &&
			s.edgeMachineMatches(ctx, machine, child) {
			return parent.SessionAddress, nil
		}
	}
	return event.SessionAddress{}, errors.New("task-tree edge could not be verified")
}

func (s *Session) edgeMachineMatches(
	ctx context.Context,
	machine string,
	child tool.PeerSession,
) bool {
	if strings.EqualFold(machine, child.Machine) {
		return true
	}
	resolved, err := s.describePeer(
		ctx,
		event.SessionAddress{Machine: machine, Session: child.Session},
	)
	return err == nil && strings.EqualFold(resolved.Machine, child.Machine)
}

func (s *Session) sameTree(ctx context.Context, peer tool.PeerSession) bool {
	s.mu.Lock()
	id := s.state.Session.ID
	s.mu.Unlock()
	if peer.Session == id && strings.EqualFold(peer.Machine, s.deps.machine()) {
		return true
	}
	self, err := s.describePeer(ctx, event.SessionAddress{Session: id})
	if err != nil {
		return false
	}
	root, err := s.treeRoot(ctx, self)
	if err != nil {
		return false
	}
	other, err := s.treeRoot(ctx, peer)
	return err == nil && root.Session == other.Session &&
		strings.EqualFold(root.Machine, other.Machine)
}

func (s *Session) confirmScope(ctx context.Context, action, effect string) error {
	call := tool.CallFrom(ctx)
	if call.Confirm == nil {
		return errors.New(
			"this cross-session action requires explicit approval; resume in an interactive ev session",
		)
	}
	ok, err := call.Confirm(ctx, llm.ToolCall{ID: call.ID, Name: "session_" + action}, effect)
	if err != nil {
		return err
	}
	if !ok {
		return errors.New("the user denied this cross-session action; do not retry it unchanged")
	}
	return ctx.Err()
}

func (s *Session) authorizePeer(
	ctx context.Context,
	action string,
	peer tool.PeerSession,
	content string,
	force bool,
) error {
	if !force && s.sameTree(ctx, peer) {
		return ctx.Err()
	}
	return s.confirmScope(
		ctx,
		action,
		fmt.Sprintf(
			"%s session %s on %s outside the verified task tree: %s",
			action,
			peer.Session,
			peer.Machine,
			content,
		),
	)
}

func (s *Session) listPeers(ctx context.Context, r tool.SessionRequest) (tool.SessionReply, error) {
	identity, err := s.peerQuery(
		ctx,
		tool.SessionQuery{Action: "identify", Target: event.SessionAddress{Machine: r.Machine}},
	)
	if err != nil {
		return tool.SessionReply{}, err
	}
	target := event.SessionAddress{Machine: identity.Machine, Via: identity.Via}
	if r.Scope == "all" {
		if err := s.confirmScope(
			ctx,
			"list",
			fmt.Sprintf(
				"list session titles and working directories on machine %q outside this task tree (offset %d, limit %d)",
				target.Machine,
				r.After,
				pageLimit(r.Limit),
			),
		); err != nil {
			return tool.SessionReply{}, err
		}
	}
	out, err := s.peerQuery(
		ctx,
		tool.SessionQuery{
			Action: "list",
			Target: target,
			After:  r.After,
			Limit:  r.Limit,
		},
	)
	if err != nil || r.Scope == "all" {
		return out, err
	}
	var related []tool.PeerSession
	for _, peer := range out.Sessions {
		full, err := s.describePeer(ctx, peer.SessionAddress)
		if err == nil && s.sameTree(ctx, full) {
			related = append(related, peer)
		}
	}
	out.Sessions = related
	return out, nil
}

func (s *Session) harnessIdentity() any {
	s.mu.Lock()
	defer s.mu.Unlock()
	specs := s.tools.Specs()
	if captured := s.state.ModelContext; captured != nil && captured.Tools != nil {
		specs = *captured.Tools
	}
	limit := tool.MaxSubagents
	if s.state.Session.Parent != nil {
		limit = 0
	}
	var tools []string
	for _, spec := range specs {
		tools = append(tools, spec.Name)
	}
	slices.Sort(tools)
	return struct {
		Harness      string                  `json:"harness"`
		Session      event.SessionAddress    `json:"identity"`
		Parent       *event.Parent           `json:"parent,omitzero"`
		Cwd          string                  `json:"cwd"`
		Workspace    *event.WorkspaceIntent  `json:"workspace,omitzero"`
		Discovery    *event.DiscoveryContext `json:"discovery,omitzero"`
		Permissions  string                  `json:"permissions"`
		Tools        []string                `json:"tools"`
		MaxSubagents int                     `json:"max_subagents"`
		Lifecycle    string                  `json:"lifecycle"`
	}{
		"ev",
		event.SessionAddress{Machine: s.deps.machine(), Session: s.state.Session.ID},
		s.state.Session.Parent,
		s.state.Session.Cwd,
		s.state.Session.Workspace,
		s.state.Session.Discovery,
		s.state.Session.Settings.Permissions,
		tools,
		limit,
		"server-owned session; clients can detach; shared files are not isolation; peer mail does not wake idle sessions; unrelated access requires explicit approval",
	}
}
