package cli

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"syscall"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func (o *options) validateProject(command string) error {
	if err := o.validateProjectShape(); err != nil {
		return err
	}
	if err := o.validateProjectOverrides(); err != nil {
		return err
	}
	if command == "" {
		return nil
	}
	if command == "sessions" && o.projectRetry == "" && !o.present["base"] {
		return nil
	}
	if o.present["project"] || o.present["base"] || o.present["project-retry"] {
		return fmt.Errorf("project creation flags are unsupported for ev %s", command)
	}
	return nil
}

func (o *options) validateProjectShape() error {
	for _, name := range []string{"project", "base", "project-retry"} {
		value := map[string]string{"project": o.project, "base": o.base, "project-retry": o.projectRetry}[name]
		if o.present[name] && value == "" {
			return fmt.Errorf("--%s must not be empty", name)
		}
	}
	if o.present["base"] && !o.present["project"] {
		return errors.New("--base requires --project")
	}
	if o.present["project"] && o.present["cwd"] {
		return errors.New("--project and --cwd are mutually exclusive")
	}
	return nil
}

func (o *options) validateProjectOverrides() error {
	if o.projectRetry == "" {
		return nil
	}
	for _, flag := range []string{"project", "base", "cwd", "provider", "model", "effort", "permissions"} {
		if o.present[flag] {
			return errors.New(
				"--project-retry uses the original request; do not supply creation overrides",
			)
		}
	}
	return nil
}

func (a *app) projects(ctx context.Context, args []string) error {
	var o options
	rest, err := a.parse("projects", args, &o, nil)
	if err != nil {
		return err
	}
	show := len(rest) == 2 && rest[0] == "show"
	if len(rest) != 0 && !show {
		return errUsage
	}
	t, err := a.connect(ctx, &o)
	if err != nil {
		return err
	}
	if show {
		p, err := t.client.Project(ctx, rest[1])
		if err != nil {
			return err
		}
		return a.writeProject(t, p)
	}
	if len(rest) != 0 {
		return errUsage
	}
	return a.listProjects(ctx, t)
}

func (a *app) listProjects(ctx context.Context, t target) error {
	catalog, err := t.client.Projects(ctx)
	if err != nil {
		return err
	}
	slices.SortFunc(
		catalog,
		func(a, b server.ConfiguredProject) int { return cmp.Compare(a.Alias, b.Alias) },
	)
	for _, p := range catalog {
		if err := a.writeProject(t, p); err != nil {
			return err
		}
	}
	return nil
}

func (a *app) writeProject(t target, p server.ConfiguredProject) error {
	_, err := fmt.Fprintf(
		a.io.Out,
		"%s\t%s\t%s\t%s\t%s\n",
		t.host(),
		p.Alias,
		p.Repository,
		p.BaseBranch,
		p.RepositoryKey,
	)
	return err
}

type savedProject struct {
	Endpoint string                      `json:"endpoint"`
	Remote   string                      `json:"remote"`
	Request  server.ProjectCreateRequest `json:"request"`
}

func (a *app) projectRequest(
	ctx context.Context,
	t target,
	o *options,
) (server.ProjectCreateRequest, error) {
	root := filepath.Join(a.paths.State, "project-requests")
	if o.projectRetry != "" {
		saved, err := loadProjectRequest(root, o.projectRetry, t.name, t.client.Endpoint())
		return saved, err
	}
	p, err := t.client.Project(ctx, o.project)
	if err != nil {
		return server.ProjectCreateRequest{}, err
	}
	serverInfo, err := t.client.Check(ctx)
	if err != nil {
		return server.ProjectCreateRequest{}, err
	}
	var models server.Models
	if o.provider != "" {
		if models, err = t.client.Models(ctx); err != nil {
			return server.ProjectCreateRequest{}, err
		}
	}
	settings, err := models.Select(serverInfo.Defaults, o.provider, o.model)
	if err != nil {
		return server.ProjectCreateRequest{}, err
	}
	settings.Effort = cmp.Or(o.effort, settings.Effort)
	settings.Permissions = cmp.Or(o.permissions, settings.Permissions)
	request := server.ProjectCreateRequest{
		ProjectRequest: session.ProjectRequest{
			ID:           event.NewID(),
			Alias:        p.Alias,
			EndpointHash: p.EndpointHash,
			Repository:   p.RepositoryKey,
			Settings:     settings,
		},
	}
	base := p.BaseBranch
	if o.present["base"] {
		base = o.base
	}
	request.Base = &base
	return request, saveProjectRequest(root, t.name, request, t.client.Endpoint())
}

func loadProjectRequest(
	root, id, remote string,
	endpoint ...string,
) (server.ProjectCreateRequest, error) {
	var saved savedProject
	if !event.ValidID(id) {
		return saved.Request, errors.New("invalid project retry id")
	}
	dir, err := os.OpenRoot(root)
	if err != nil {
		return saved.Request, err
	}
	defer func() { _ = dir.Close() }()
	f, err := dir.OpenFile(id+".json", os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return saved.Request, err
	}
	defer func() { _ = f.Close() }()
	stat, err := f.Stat()
	if err != nil {
		return saved.Request, err
	}
	if !stat.Mode().IsRegular() || stat.Size() > 64<<10 {
		return saved.Request, errors.New("invalid saved project request file")
	}
	data, err := io.ReadAll(io.LimitReader(f, 64<<10+1))
	if err != nil {
		return saved.Request, err
	}
	if err = json.Unmarshal(data, &saved); err != nil {
		return saved.Request, err
	}
	if err := saved.validate(id, remote, endpoint); err != nil {
		return saved.Request, err
	}
	if err := f.Sync(); err != nil {
		return saved.Request, err
	}
	return saved.Request, syncProjectRequestDirs(root)
}

func (saved savedProject) validate(id, remote string, endpoint []string) error {
	if len(endpoint) > 0 && saved.Endpoint != endpoint[0] {
		return errors.New(
			"project retry server endpoint changed; restore the original remote configuration",
		)
	}
	if saved.Remote != remote || saved.Request.ID != id || len(saved.Request.Env) != 0 {
		return errors.New(
			"project retry requires the original id and --remote target without environment",
		)
	}
	return nil
}

func saveProjectRequest(
	root, remote string,
	request server.ProjectCreateRequest,
	endpoint ...string,
) error {
	// persist immutable retry input before any request can reach the server.
	request.Env = nil
	saved := savedProject{Remote: remote, Request: request}
	if len(endpoint) > 0 {
		saved.Endpoint = endpoint[0]
	}
	data, err := json.Marshal(saved)
	if err != nil {
		return err
	}
	if err = os.MkdirAll(root, 0o700); err != nil {
		return err
	}
	f, err := os.OpenFile(
		filepath.Join(root, request.ID+".json"),
		os.O_WRONLY|os.O_CREATE|os.O_EXCL,
		0o600,
	)
	if err != nil {
		return err
	}
	_, err = f.Write(data)
	if err == nil {
		err = f.Sync()
	}
	err = errors.Join(err, f.Close())
	if err != nil {
		return err
	}
	return syncProjectRequestDirs(root)
}

func syncProjectRequestDirs(root string) error {
	for _, path := range []string{root, filepath.Dir(root)} {
		dir, err := os.Open(path)
		if err != nil {
			return err
		}
		err = errors.Join(dir.Sync(), dir.Close())
		if err != nil {
			return err
		}
	}
	return nil
}

func (a *app) createProject(ctx context.Context, t target, o *options) (session.Info, error) {
	request, err := a.projectRequest(ctx, t, o)
	if err != nil {
		return session.Info{}, err
	}
	_, _ = fmt.Fprintf(
		a.io.Err,
		"ev: project %s repository %s on %s (session %s)\n",
		request.Alias,
		request.Repository,
		t.host(),
		request.ID,
	)
	info, err := t.client.CreateProject(ctx, request, func(frame server.ProjectFrame) {
		if frame.Message != "" {
			_, _ = fmt.Fprintln(a.io.Err, "ev:", frame.Message)
		}
	})
	if err != nil {
		return info, fmt.Errorf(
			"%w; retry with ev --remote=%s --project-retry=%s",
			err,
			t.name,
			request.ID,
		)
	}
	_, _ = fmt.Fprintf(
		a.io.Err,
		"ev: workspace %s branch %s base %s\n",
		info.Cwd,
		info.Workspace.Branch,
		info.Provisioning.Commit,
	)
	return info, nil
}

func (a *app) projectSessions(
	ctx context.Context,
	t target,
	o *options,
	infos []session.Info,
	selection sessionSelection,
) error {
	p, err := t.client.Project(ctx, o.project)
	if err != nil {
		return err
	}
	_, _ = fmt.Fprintf(
		a.io.Err,
		"ev: filtering repository %s (alias %s on %s)\n",
		p.RepositoryKey,
		p.Alias,
		t.host(),
	)
	rows := tag(t.host(), infos)
	if o.remote == "" {
		machines, _ := t.client.Machines(ctx)
		rows = append(rows, a.tailnetSessions(ctx, machines)...)
	}
	rows = slices.DeleteFunc(rows, func(r row) bool { return r.Repo != p.RepositoryKey })
	return writeSessions(a.io.Out, selection.filter(rows))
}
