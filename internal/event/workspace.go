package event

import (
	"errors"
	"path/filepath"
	"slices"
	"strings"

	"github.com/cirocosta/ev/internal/skill"
)

// Persisted managed-workspace lifecycle event types.
const (
	TypeWorkspaceBase  = "workspace_base"
	TypeWorkspaceReady = "workspace_ready"
	TypeWorkspaceError = "workspace_error"
)

// WorkspaceIntent is the immutable target recorded before filesystem side effects.
// RequestHash fingerprints raw request presence/values, not current defaults
// or environment secrets. EndpointHash identifies the full validated endpoint.
type WorkspaceIntent struct {
	Materialization string `json:"materialization,omitzero"`
	Alias           string `json:"alias"`
	Endpoint        string `json:"endpoint"`
	EndpointHash    string `json:"endpoint_hash"`
	Repository      string `json:"repository"`
	RequestHash     string `json:"request_hash"`
	BaseRef         string `json:"base_ref"`
	ID              string `json:"id"`
	Path            string `json:"path"`
	Branch          string `json:"branch"`
}

// WorkspaceBase pins source and recipe before materialization.
type WorkspaceBase struct {
	RecipeKey string `json:"recipe_key,omitzero"`
	Commit    string `json:"commit"`
}

// WorkspaceReady confirms the original binding and captures discovery before
// the runtime is published. A later resume never rediscovers these inputs.
type WorkspaceReady struct {
	ID           string        `json:"id"`
	Path         string        `json:"path"`
	Branch       string        `json:"branch"`
	Commit       string        `json:"commit"`
	Instructions string        `json:"instructions,omitzero"`
	Skills       []skill.Skill `json:"skills,omitzero"`
}

// WorkspaceError is a safe, phase-specific failure, not raw Git output.
// It preserves the selected commit; a matching creation retry may continue.
type WorkspaceError struct {
	Phase   string `json:"phase"`
	Message string `json:"message"`
}

// WorkspaceState is derived only by the session fold. The initial intent stays
// in Session.Workspace; a provisioning error never implies resource deletion.
type WorkspaceState struct {
	RecipeKey string          `json:"recipe_key,omitzero"`
	Commit    string          `json:"commit,omitzero"`
	Ready     bool            `json:"ready"`
	Error     *WorkspaceError `json:"error,omitzero"`
}

// Runnable reports whether the log permits agent input and turn execution.
// It does not replace filesystem verification or a successful journal sync.
func (s *State) Runnable() bool {
	return s.Session.ID != "" && (s.Workspace == nil || s.Workspace.Ready)
}

func (w *WorkspaceIntent) check(info *Session) error {
	if !ValidID(info.ID) || w.ID != info.ID || w.Path != info.Cwd ||
		!filepath.IsAbs(w.Path) || filepath.Clean(w.Path) != w.Path ||
		(w.Materialization != "empty-v1" && w.Branch != "ev/task/"+info.ID) {
		return errors.New("workspace intent does not match session binding")
	}
	if err := w.checkTarget(); err != nil {
		return err
	}
	if info.Parent != nil || info.Routine != nil || info.Instructions != "" ||
		len(info.Skills) != 0 {
		return errors.New(
			"workspace intent cannot include a parent, routine or premature discovery",
		)
	}
	return nil
}

func (w *WorkspaceIntent) checkTarget() error {
	if w.Materialization != "" && w.Materialization != "git-copy-v1" &&
		w.Materialization != "empty-v1" {
		return errors.New("unsupported workspace materialization")
	}
	if w.Materialization == "empty-v1" {
		if w.Alias != "" || w.Endpoint != "" || w.Repository != "" || w.EndpointHash != "" ||
			w.BaseRef != "" ||
			w.Branch != "" ||
			!hexDigest(w.RequestHash, 64) {
			return errors.New("empty workspace cannot include a Git target")
		}
	} else if w.Alias == "" || w.Endpoint == "" || w.Repository == "" ||
		!hexDigest(w.EndpointHash, 64) || !hexDigest(w.RequestHash, 64) ||
		!strings.HasPrefix(w.BaseRef, "refs/heads/") || w.BaseRef == "refs/heads/" {
		return errors.New("workspace intent is incomplete")
	}
	return nil
}

func hexDigest(value string, size int) bool {
	if len(value) != size {
		return false
	}
	for _, c := range value {
		if (c < '0' || c > '9') && (c < 'a' || c > 'f') {
			return false
		}
	}
	return true
}

func (s *State) pendingWorkspace() error {
	if s.Workspace == nil || s.Workspace.Ready {
		return errors.New("workspace transition requires pending managed intent")
	}
	return nil
}

func (s *State) applyWorkspaceBase(e Event) error {
	if err := s.pendingWorkspace(); err != nil {
		return err
	}
	if s.Session.Workspace.Materialization == "empty-v1" {
		return errors.New("empty workspace cannot select a Git base")
	}
	b := e.WorkspaceBase
	if b == nil || s.Workspace.Commit != "" ||
		(!hexDigest(b.Commit, 40) && !hexDigest(b.Commit, 64)) {
		return errors.New("workspace base requires one immutable commit selection")
	}
	if s.Session.Workspace.Materialization == "git-copy-v1" &&
		(!hexDigest(b.RecipeKey, 64) || !hexDigest(b.Commit, 40)) {
		return errors.New("workspace base requires SHA-1 commit and materialization recipe")
	}
	if b.RecipeKey != "" && !hexDigest(b.RecipeKey, 64) {
		return errors.New("invalid workspace recipe")
	}
	s.Workspace.RecipeKey = b.RecipeKey
	s.Workspace.Commit = b.Commit
	s.Workspace.Error = nil
	return nil
}

func (s *State) applyWorkspaceReady(e Event) error {
	if err := s.pendingWorkspace(); err != nil {
		return err
	}
	r := e.WorkspaceReady
	w := s.Session.Workspace
	if r == nil || (s.Workspace.Commit == "" && w.Materialization != "empty-v1") {
		return errors.New("workspace readiness requires a selected base")
	}
	if r.ID != w.ID || r.Path != w.Path || r.Branch != w.Branch || r.Commit != s.Workspace.Commit {
		return errors.New("workspace readiness does not match recorded binding")
	}
	s.Session.Instructions = r.Instructions
	s.Session.Skills = slices.Clone(r.Skills)
	s.Workspace.Ready = true
	s.Workspace.Error = nil
	return nil
}

func (s *State) applyWorkspaceError(e Event) error {
	if err := s.pendingWorkspace(); err != nil {
		return err
	}
	problem := e.WorkspaceError
	if problem == nil || problem.Phase == "" || problem.Message == "" || len(problem.Phase) > 64 ||
		len(problem.Message) > 1024 {
		return errors.New("workspace error requires a bounded safe phase and message")
	}
	copyProblem := *problem
	s.Workspace.Error = &copyProblem
	return nil
}

// DiscoveryContext identifies an owned workspace without provisioning another.
// Only the executing manager may resolve it from its recorded owner binding.
type DiscoveryContext struct {
	Materialization string `json:"materialization,omitzero"`
	Owner           string `json:"owner"`
	Root            string `json:"root"`
	Repository      string `json:"repository"`
}

func (d *DiscoveryContext) check(cwd string) error {
	rel, err := filepath.Rel(d.Root, cwd)
	if !ValidID(d.Owner) || !d.validRepository() || !filepath.IsAbs(d.Root) ||
		filepath.Clean(d.Root) != d.Root ||
		err != nil ||
		!filepath.IsLocal(rel) {
		return errors.New("discovery context does not contain session cwd")
	}
	return nil
}

func (d *DiscoveryContext) validRepository() bool {
	if d.Materialization == "empty-v1" {
		return d.Repository == ""
	}
	return d.Materialization == "" && d.Repository != ""
}
