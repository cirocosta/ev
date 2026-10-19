package memory

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"time"
)

// Proposal kinds: consolidation proposes what a person should decide.
const (
	// ProposePromote moves a fact to a broader level, such as a session
	// fact that holds for the whole project.
	ProposePromote = "promote"
	// ProposeForget forgets a fact that newer ones make obsolete.
	ProposeForget = "forget"
)

// Proposal states.
const (
	ProposalOpen     = "open"
	ProposalAccepted = "accepted"
	ProposalRejected = "rejected"
)

// Proposal is a change that consolidation suggests and a person accepts
// or rejects: a promotion of a fact to Level, or forgetting it. Session
// names the session of a session fact.
type Proposal struct {
	ID      string    `json:"id"`
	Kind    string    `json:"kind"`
	Fact    string    `json:"fact"`
	Session string    `json:"session,omitzero"`
	Level   string    `json:"level,omitzero"`
	Scope   string    `json:"scope,omitzero"`
	Text    string    `json:"text"`
	Reason  string    `json:"reason"`
	Created time.Time `json:"created"`
	Status  string    `json:"status"`
	Decided time.Time `json:"decided,omitzero"`
	By      string    `json:"by,omitzero"`
}

// proposalsFile holds every state of every proposal, appended.
const proposalsFile = "proposals.jsonl"

// Propose records an open proposal unless one for the same fact and
// change is open or was rejected: a person who said no is not asked
// again.
func (s *Store) Propose(p Proposal) (Proposal, bool, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, old := range s.proposals {
		if old.Fact == p.Fact && old.Kind == p.Kind && old.Level == p.Level &&
			old.Status != ProposalAccepted {
			return old, false, nil
		}
	}
	p.ID, p.Created, p.Status = NewID(), s.now(), ProposalOpen
	if err := s.appendProposal(p); err != nil {
		return p, false, err
	}
	s.proposals = append(s.proposals, p)
	return p, true, nil
}

// Proposals returns the open proposals, oldest first.
func (s *Store) Proposals() []Proposal {
	s.mu.Lock()
	defer s.mu.Unlock()
	var out []Proposal
	for _, p := range s.proposals {
		if p.Status == ProposalOpen {
			out = append(out, p)
		}
	}
	return out
}

// Decide records that by accepted or rejected the open proposal id and
// returns it; the caller applies an accepted one first.
func (s *Store) Decide(id string, accept bool, by string) (Proposal, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	i := slices.IndexFunc(s.proposals, func(p Proposal) bool { return p.ID == id })
	if i < 0 || s.proposals[i].Status != ProposalOpen {
		return Proposal{}, errors.New("no open proposal " + id)
	}
	p := s.proposals[i]
	p.Status, p.Decided, p.By = ProposalRejected, s.now(), by
	if accept {
		p.Status = ProposalAccepted
	}
	if err := s.appendProposal(p); err != nil {
		return p, err
	}
	s.proposals[i] = p
	return p, nil
}

// Proposal returns the proposal with id.
func (s *Store) Proposal(id string) (Proposal, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	i := slices.IndexFunc(s.proposals, func(p Proposal) bool { return p.ID == id })
	if i < 0 {
		return Proposal{}, false
	}
	return s.proposals[i], true
}

func (s *Store) appendProposal(p Proposal) error {
	line, err := json.Marshal(p)
	if err != nil {
		return err
	}
	file, err := os.OpenFile(filepath.Join(s.dir, proposalsFile),
		os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	_, err = file.Write(append(line, '\n'))
	return errors.Join(err, file.Close())
}

// loadProposals reads the latest state of each proposal.
func (s *Store) loadProposals() error {
	lines, err := readLines(filepath.Join(s.dir, proposalsFile))
	if err != nil {
		return err
	}
	for _, line := range lines {
		var p Proposal
		if json.Unmarshal(line, &p) != nil || !ValidID(p.ID) {
			continue
		}
		if i := slices.IndexFunc(
			s.proposals,
			func(o Proposal) bool { return o.ID == p.ID },
		); i >= 0 {
			s.proposals[i] = p
		} else {
			s.proposals = append(s.proposals, p)
		}
	}
	return nil
}
