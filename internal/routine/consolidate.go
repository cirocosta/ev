package routine

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
)

// ConsolidateName names the routine that tidies memory and its results.
const ConsolidateName = "consolidate"

// consolidateWait is the least time between two consolidations of one
// scope: memory changes slowly, and each run costs a model call.
const consolidateWait = 6 * time.Hour

// minFacts is how many facts a scope holds before it is worth tidying;
// a session is looked at for promotions with any.
const minFacts = 4

// Consolidate is the routine that tidies memory: it merges duplicate
// facts and rewrites unclear or contradicted ones of the machine and of
// each project, and proposes forgetting obsolete facts and promoting
// session facts that hold more widely, for a person to decide. Every
// change it makes is a version, marked as its own, that a person can
// revert.
type Consolidate struct {
	Store *memory.Store
	// Sessions lists the loaded sessions that hold facts of their own,
	// with the project each is in.
	Sessions func() []SessionFacts
	// Provider returns the model that consolidates; a cheap one does.
	Provider func() (llm.Provider, error)
}

// SessionFacts are the facts of one session, which consolidation may
// propose to promote.
type SessionFacts struct {
	ID      string
	Project string
	Facts   []event.Fact
}

// Consolidated is what one run did, for clients to show.
type Consolidated struct {
	Merged    int `json:"merged"`
	Rewritten int `json:"rewritten"`
	Proposed  int `json:"proposed"`
}

// Name implements Routine.
func (c *Consolidate) Name() string { return ConsolidateName }

// Targets lists the machine, each project, and each session with facts;
// a marker is a hash of what the model would read.
func (c *Consolidate) Targets(context.Context) ([]Target, error) {
	var targets []Target
	add := func(id string, facts []event.Fact, least int) {
		if len(facts) >= least {
			targets = append(targets, Target{ID: id, Marker: marker(facts), Wait: consolidateWait})
		}
	}
	add("machine", c.Store.Facts(event.LevelMachine, "", false), minFacts)
	for key := range c.Store.Digests() {
		// every server holds the project; one tidies it, so that they
		// neither repeat the model's work nor rewrite each other.
		if c.Store.Steward(key) == c.Store.Machine {
			add("project-"+hash(key), c.Store.Facts(event.LevelProject, key, false), minFacts)
		}
	}
	if c.Sessions != nil {
		for _, s := range c.Sessions() {
			add("session-"+s.ID, s.Facts, 1)
		}
	}
	return targets, nil
}

func marker(facts []event.Fact) string {
	h := sha256.New()
	for _, f := range facts {
		_, _ = fmt.Fprintf(h, "%s|%s|%t\n", f.ID, f.Text, f.Pinned)
	}
	return hex.EncodeToString(h.Sum(nil)[:8])
}

func hash(key string) string {
	sum := sha256.Sum256([]byte(key))
	return hex.EncodeToString(sum[:8])
}

const consolidateInstructions = `You tidy the memory of ev, a coding agent: short facts it keeps about a project, a machine, or one session.
You read numbered facts and reply with only a JSON object, no prose and no code fence:
{"merge": [{"ids": ["m..."], "text": "...", "reason": "..."}],
 "rewrite": [{"id": "m...", "text": "...", "reason": "..."}],
 "forget": [{"id": "m...", "reason": "..."}],
 "promote": [{"id": "m...", "level": "project or machine", "reason": "..."}]}
- merge: two or more facts that say the same or overlap; one text of at most 300 characters keeps everything true in them.
- rewrite: a fact that is unclear on its own, or that a newer fact contradicts; keep its meaning, fix only that.
- forget: a fact a newer one makes obsolete. Never forget pinned facts.
- promote: only for facts listed as session facts: one that holds for the whole project (a convention, a command, a pitfall) goes to project; one about this computer (a path, a toolchain) goes to machine. Skip facts already covered by a project or machine fact.
Change only what clearly needs it; empty lists are the usual answer. Every reason is one short sentence. Never add facts or details the facts do not state, and never write secrets.`

// Run tidies one scope.
func (c *Consolidate) Run(ctx context.Context, target Target, _ *Result) (json.RawMessage, error) {
	scope, err := c.scope(target.ID)
	if err != nil {
		return nil, err
	}
	provider, err := c.Provider()
	if err != nil {
		return nil, err
	}
	response, err := provider.Complete(ctx, llm.Request{
		Instructions: consolidateInstructions,
		Messages:     []llm.Message{{Role: llm.User, Text: scope.prompt()}},
	}, nil)
	if err != nil {
		return nil, err
	}
	plan, err := ParseConsolidation(response.Message.Text)
	if err != nil {
		return nil, err
	}
	return json.Marshal(c.apply(scope, plan))
}

// scope is what one run reads: the facts it may change, and for a
// session, the project and machine facts its promotions must not repeat.
type scope struct {
	facts   []event.Fact
	context []event.Fact
	session string
	project string
}

func (c *Consolidate) scope(id string) (scope, error) {
	if id == "machine" {
		return scope{facts: c.Store.Facts(event.LevelMachine, "", false)}, nil
	}
	for key := range c.Store.Digests() {
		if "project-"+hash(key) == id {
			return scope{facts: c.Store.Facts(event.LevelProject, key, false), project: key}, nil
		}
	}
	if s, ok := c.session(id); ok {
		context := c.Store.Facts(event.LevelMachine, "", false)
		if s.Project != "" {
			context = append(context, c.Store.Facts(event.LevelProject, s.Project, false)...)
		}
		return scope{facts: s.Facts, context: context, session: s.ID, project: s.Project}, nil
	}
	return scope{}, fmt.Errorf("no facts to tidy for %s", id)
}

func (c *Consolidate) session(id string) (SessionFacts, bool) {
	if c.Sessions == nil {
		return SessionFacts{}, false
	}
	for _, s := range c.Sessions() {
		if "session-"+s.ID == id {
			return s, true
		}
	}
	return SessionFacts{}, false
}

func (s scope) prompt() string {
	var b strings.Builder
	title := "Facts"
	if s.session != "" {
		title = "Session facts"
	}
	b.WriteString(title + ":\n")
	writeFacts(&b, s.facts)
	if len(s.context) > 0 {
		b.WriteString("\nProject and machine facts, for reference only:\n")
		writeFacts(&b, s.context)
	}
	return b.String()
}

func writeFacts(b *strings.Builder, facts []event.Fact) {
	for _, f := range facts {
		pinned := ""
		if f.Pinned {
			pinned = ", pinned"
		}
		fmt.Fprintf(b, "- %s (%s, updated %s%s): %s\n",
			f.ID, f.Level, f.Updated.Format("2006-01-02"), pinned, f.Text)
	}
}

// Consolidation is what the model suggests for one scope.
type Consolidation struct {
	Merge []struct {
		IDs    []string `json:"ids"`
		Text   string   `json:"text"`
		Reason string   `json:"reason"`
	} `json:"merge"`
	Rewrite []struct {
		ID     string `json:"id"`
		Text   string `json:"text"`
		Reason string `json:"reason"`
	} `json:"rewrite"`
	Forget []struct {
		ID     string `json:"id"`
		Reason string `json:"reason"`
	} `json:"forget"`
	Promote []struct {
		ID     string `json:"id"`
		Level  string `json:"level"`
		Reason string `json:"reason"`
	} `json:"promote"`
}

// ParseConsolidation reads a consolidation from a model's reply, which
// may wrap the JSON in a code fence or prose.
func ParseConsolidation(text string) (Consolidation, error) {
	start, end := strings.Index(text, "{"), strings.LastIndex(text, "}")
	if start < 0 || end < start {
		return Consolidation{}, fmt.Errorf("no consolidation in the reply %q", clip(text, 200))
	}
	var c Consolidation
	if err := json.Unmarshal([]byte(text[start:end+1]), &c); err != nil {
		return Consolidation{}, fmt.Errorf("unreadable consolidation: %w", err)
	}
	return c, nil
}

// by marks the versions consolidation writes.
var by = event.FactSource{Routine: ConsolidateName}

// apply makes the merges and rewrites of a store scope and records the
// proposals; an item that names a fact outside the scope, or that the
// store refuses, is skipped. A session's facts live in its log, which a
// routine never writes, so a session scope only gets proposals.
func (c *Consolidate) apply(s scope, plan Consolidation) Consolidated {
	var done Consolidated
	in := func(id string) (event.Fact, bool) {
		i := slices.IndexFunc(s.facts, func(f event.Fact) bool { return f.ID == id })
		if i < 0 || s.session == "" && !c.unchanged(s.facts[i]) {
			return event.Fact{}, false
		}
		return s.facts[i], true
	}
	if s.session == "" {
		done.Merged = c.merge(plan, in)
		done.Rewritten = c.rewrite(plan, in)
	}
	done.Proposed = c.propose(s, plan, in)
	return done
}

// merge writes each merged text to one fact, a pinned one when there is
// one, and forgets the rest, saying where they went. A merge of two
// pinned facts is left to a person.
func (c *Consolidate) merge(plan Consolidation, in func(string) (event.Fact, bool)) int {
	n := 0
	for _, m := range plan.Merge {
		ids, ok := survivorFirst(m.IDs, in)
		if !ok {
			continue
		}
		if c.mergeInto(ids, m.Text, m.Reason) {
			n++
		}
	}
	return n
}

// survivorFirst orders ids with the fact that keeps the merged text
// first, and reports whether the merge may go ahead.
func survivorFirst(ids []string, in func(string) (event.Fact, bool)) ([]string, bool) {
	var unique []string
	for _, id := range ids {
		if !slices.Contains(unique, id) {
			unique = append(unique, id)
		}
	}
	ids = unique
	if len(ids) < 2 || !all(ids, in) {
		return nil, false
	}
	pinned := 0
	for i, id := range ids {
		if f, _ := in(id); f.Pinned {
			pinned++
			ids[0], ids[i] = ids[i], ids[0]
		}
	}
	return ids, pinned <= 1
}

// mergeInto forgets the others first, since the merged text resembles
// them, and restores them if the store refuses the text.
func (c *Consolidate) mergeInto(ids []string, text, reason string) bool {
	forget, restore := true, false
	for _, id := range ids[1:] {
		edit := memory.Edit{Forgotten: &forget, Reason: memory.MergedInto + ids[0]}
		_, _ = c.Store.Change(id, edit, by)
	}
	if _, err := c.Store.Change(ids[0], memory.Edit{Text: &text, Reason: reason}, by); err != nil {
		for _, id := range ids[1:] {
			_, _ = c.Store.Change(id, memory.Edit{Forgotten: &restore, Reason: "merge refused"}, by)
		}
		return false
	}
	return true
}

func (c *Consolidate) rewrite(plan Consolidation, in func(string) (event.Fact, bool)) int {
	n := 0
	for _, r := range plan.Rewrite {
		if f, ok := in(r.ID); !ok || f.Pinned {
			continue
		}
		text := r.Text
		if _, err := c.Store.Change(
			r.ID,
			memory.Edit{Text: &text, Reason: r.Reason},
			by,
		); err == nil {
			n++
		}
	}
	return n
}

// propose records what a person should decide, and counts the
// proposals that are new.
func (c *Consolidate) propose(s scope, plan Consolidation, in func(string) (event.Fact, bool)) int {
	n := 0
	record := func(p memory.Proposal) {
		if c.record(p) {
			n++
		}
	}
	for _, f := range plan.Forget {
		if fact, ok := in(f.ID); ok && !fact.Pinned {
			record(forgetProposal(fact, s.session, f.Reason))
		}
	}
	for _, p := range plan.Promote {
		fact, ok := in(p.ID)
		scope, valid := s.promotion(p.Level)
		if ok && valid {
			record(memory.Proposal{
				Kind: memory.ProposePromote, Fact: p.ID, Session: s.session,
				Level: p.Level, Scope: scope, Text: fact.Text, Reason: p.Reason,
			})
		}
	}
	return n
}

// forgetProposal proposes to forget fact, naming where its card shows:
// its session, or its level and, for a project, the project.
func forgetProposal(fact event.Fact, session, reason string) memory.Proposal {
	p := memory.Proposal{
		Kind: memory.ProposeForget, Fact: fact.ID, Session: session,
		Level: fact.Level, Text: fact.Text, Reason: reason,
	}
	if fact.Level == event.LevelProject {
		p.Scope = fact.Scope
	}
	return p
}

func (c *Consolidate) record(p memory.Proposal) bool {
	_, added, err := c.Store.Propose(p)
	return err == nil && added
}

// promotion returns the scope a session fact promoted to level goes to,
// and whether the promotion can be made at all.
func (s scope) promotion(level string) (string, bool) {
	switch {
	case s.session == "":
		return "", false
	case level == event.LevelMachine:
		return "", true
	case level == event.LevelProject && s.project != "":
		return s.project, true
	}
	return "", false
}

// unchanged reports whether the store still holds f as the run read it:
// a person's edit while the model thought wins over the model's plan.
func (c *Consolidate) unchanged(f event.Fact) bool {
	now, ok := c.Store.Get(f.ID)
	return ok && !now.Forgotten && now.Updated.Equal(f.Updated)
}

func all(ids []string, in func(string) (event.Fact, bool)) bool {
	for _, id := range ids {
		if _, ok := in(id); !ok {
			return false
		}
	}
	return true
}
