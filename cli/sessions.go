package cli

import (
	"cmp"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"text/tabwriter"
	"time"

	client "github.com/cirocosta/ev/sdk/go"
	evapi "github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
)

// create starts a session on t as o describes.
func (a *app) create(ctx context.Context, t target, o *options) (evapi.SessionInfo, error) {
	if o.project != "" || o.projectRetry != "" {
		return a.createProject(ctx, t, o)
	}
	request := evapi.CreateRequest{
		ID:          event.NewID(),
		Provider:    o.provider,
		Model:       o.model,
		Effort:      o.effort,
		Permissions: o.permissions,
	}
	cwd, err := a.cwd(t, o)
	if err != nil {
		return evapi.SessionInfo{}, err
	}
	request.Cwd = cwd
	if t.name == "" {
		request.Env = os.Environ()
	}
	return t.client.Create(ctx, request)
}

// cwd returns the session directory: --cwd, made absolute for the local
// server, or the current directory. A remote server resolves an empty
// directory to its own.
func (a *app) cwd(t target, o *options) (string, error) {
	if t.name != "" {
		if o.cwd != "" && !filepath.IsAbs(o.cwd) {
			return "", errors.New(
				"--cwd of a remote session must be an absolute path on the server",
			)
		}
		return o.cwd, nil
	}
	if o.cwd == "" {
		return os.Getwd()
	}
	return filepath.Abs(o.cwd)
}

// find returns the session that ref names: an id, a unique id prefix, or
// "last" for the latest open session in the session directory that is not a
// subagent's.
func (a *app) find(
	ctx context.Context,
	t target,
	o *options,
	ref string,
) (evapi.SessionInfo, error) {
	infos, err := t.client.List(ctx)
	if err != nil {
		return evapi.SessionInfo{}, err
	}
	if ref == "last" || ref == "" {
		return a.findLast(t, o, infos)
	}
	var matches []evapi.SessionInfo
	for _, info := range infos {
		if strings.HasPrefix(info.ID, ref) {
			matches = append(matches, info)
		}
	}
	switch {
	case len(matches) == 1:
		return matches[0], nil
	case len(matches) > 1:
		return evapi.SessionInfo{}, fmt.Errorf(
			"%q matches %d sessions; give more of the id",
			ref,
			len(matches),
		)
	}
	return evapi.SessionInfo{}, fmt.Errorf("%w %q on the %s", errNoSession, ref, t.label())
}

var errNoSession = errors.New("no session")

// locate finds the session that ref names on the server that o names. When
// o names none and ref is an id, it also looks on the tailnet's machines.
func (a *app) locate(
	ctx context.Context,
	o *options,
	ref string,
) (target, evapi.SessionInfo, error) {
	t, err := a.connect(ctx, o)
	if err != nil {
		return target{}, evapi.SessionInfo{}, err
	}
	info, err := a.find(ctx, t, o, ref)
	if !errors.Is(err, errNoSession) || o.remote != "" || ref == "" || ref == "last" {
		return t, info, err
	}
	machines, discoverErr := t.client.Machines(ctx)
	if discoverErr != nil {
		return t, info, err
	}
	for _, other := range a.servers(machines) {
		if found, findErr := a.find(ctx, other, o, ref); findErr == nil {
			return other, found, nil
		}
	}
	return t, info, fmt.Errorf("%w %q on any machine", errNoSession, ref)
}

func (a *app) findLast(t target, o *options, infos []evapi.SessionInfo) (evapi.SessionInfo, error) {
	cwd, err := a.cwd(t, o)
	if err != nil {
		return evapi.SessionInfo{}, err
	}
	for _, info := range infos {
		if resumable(info) && (cwd == "" || info.Cwd == cwd) {
			return info, nil
		}
	}
	return evapi.SessionInfo{}, fmt.Errorf(
		"no open session in %s on the %s",
		cmp.Or(cwd, "its directory"),
		t.label(),
	)
}

// resumable reports whether "last" may pick info: an open session that no
// parent started. Children are resumed by id.
func resumable(info evapi.SessionInfo) bool {
	return info.Status != evapi.StatusClosed && info.Parent == nil
}

func (a *app) sessions(ctx context.Context, args []string) error {
	var o options
	var selection sessionSelection
	rest, err := a.parse("sessions", args, &o, selection.register)
	if err != nil {
		return err
	}
	if len(rest) != 0 {
		return errUsage
	}
	if err := selection.validate(); err != nil {
		return err
	}
	t, err := a.connect(ctx, &o)
	if err != nil {
		return err
	}
	infos, err := t.client.List(ctx)
	if err != nil {
		return err
	}
	if o.project != "" {
		return a.projectSessions(ctx, t, &o, infos, selection)
	}
	if o.remote != "" {
		return writeSessions(a.io.Out, selection.filter(tag(t.name, infos)))
	}
	machines, _ := t.client.Machines(ctx)
	here := "local"
	if len(machines) > 0 {
		here = machines[0].Name
	}
	rows := append(tag(here, infos), a.tailnetSessions(ctx, machines)...)
	return writeSessions(a.io.Out, selection.filter(rows))
}

// tailnetSessions lists the sessions of the other machines of the tailnet.
func (a *app) tailnetSessions(ctx context.Context, machines []evapi.Machine) []row {
	var rows []row
	for _, t := range a.servers(machines) {
		if infos, err := t.client.List(ctx); err == nil {
			rows = append(rows, tag(t.name, infos)...)
		}
	}
	return rows
}

type row struct {
	machine string
	evapi.SessionInfo
}

func tag(machine string, infos []evapi.SessionInfo) []row {
	rows := make([]row, len(infos))
	for i, info := range infos {
		rows[i] = row{machine, info}
	}
	return rows
}

func writeSessions(out io.Writer, rows []row) error {
	w := tabwriter.NewWriter(out, 0, 4, 2, ' ', 0)
	_, _ = fmt.Fprintln(w, "ID\tMACHINE\tPARENT\tSTATUS\tUPDATED\tDIRECTORY\tTITLE")
	for _, r := range rows {
		parent := "-"
		if r.Parent != nil {
			parent = event.Short(r.Parent.Session)
		}
		_, _ = fmt.Fprintf(
			w,
			"%s\t%s\t%s\t%s\t%s\t%s\t%s\n",
			event.Short(
				r.ID,
			),
			singleLine(r.machine),
			parent,
			singleLine(r.Status),
			ago(r.Updated),
			singleLine(r.Cwd),
			singleLine(displayTitle(r.SessionInfo)),
		)
	}
	return w.Flush()
}

func ago(t time.Time) string {
	if t.IsZero() {
		return "-"
	}
	d := time.Since(t)
	switch {
	case d < time.Minute:
		return "now"
	case d < time.Hour:
		return fmt.Sprintf("%dm ago", int(d.Minutes()))
	case d < 48*time.Hour:
		return fmt.Sprintf("%dh ago", int(d.Hours()))
	}
	return t.Format("2006-01-02")
}

func (a *app) close(ctx context.Context, args []string) error {
	var o options
	var keep, discard bool
	rest, err := a.parse("close", args, &o, func(f *flag.FlagSet) {
		f.BoolVar(&keep, "keep-workspace", false, "archive without removing the managed workspace")
		f.BoolVar(
			&discard,
			"discard-workspace",
			false,
			"confirm discarding local workspace changes",
		)
	})
	if err != nil {
		return err
	}
	if len(rest) != 1 {
		return errUsage
	}
	if keep && discard {
		return errors.New("--keep-workspace and --discard-workspace are mutually exclusive")
	}
	t, info, err := a.locate(ctx, &o, rest[0])
	if err != nil {
		return err
	}
	// closing from the command line is a deliberate act: take control.
	if err := t.client.Claim(ctx, info.ID); err != nil {
		return err
	}
	err = t.client.Archive(ctx, info.ID, keep, discard)
	if client.IsCode(err, "workspace_dirty") {
		return fmt.Errorf(
			"%w; history is archived: retry ev close --keep-workspace %s to keep files, or --discard-workspace to discard local work",
			err,
			info.ID,
		)
	}
	return err
}

func (a *app) remote(ctx context.Context, args []string) error {
	if len(args) == 0 {
		return errUsage
	}
	switch args[0] {
	case "add":
		return a.remoteAdd(ctx, args[1:])
	case "list":
		return a.remoteList()
	case "remove":
		return a.remoteRemove(ctx, args[1:])
	}
	return errUsage
}

func (a *app) remoteAdd(ctx context.Context, args []string) error {
	var (
		rawURL, token   string
		stdin, makeMain bool
	)
	rest, err := a.parse("remote add", args, nil, func(flags *flag.FlagSet) {
		flags.StringVar(&rawURL, "url", "", "server URL")
		flags.BoolVar(&stdin, "token-stdin", false, "read the token from standard input")
		flags.BoolVar(&makeMain, "default", false, "make this the default remote")
	})
	if err != nil {
		return err
	}
	if len(rest) != 1 || rawURL == "" {
		return errUsage
	}
	if _, err := client.Remote(rawURL, "", ""); err != nil {
		return err
	}
	if token, err = a.readToken(stdin); err != nil {
		return err
	}
	file, err := a.paths.loadRemotes()
	if err != nil {
		return err
	}
	file.Remotes[rest[0]] = remote{URL: rawURL, Token: token}
	if makeMain || file.Default == "" {
		file.Default = rest[0]
	}
	return a.paths.saveRemotes(ctx, file)
}

func (a *app) readToken(stdin bool) (string, error) {
	if !stdin {
		return "", errors.New("the server token is required; pipe it with --token-stdin")
	}
	data, err := io.ReadAll(io.LimitReader(a.io.In, 4096))
	token := strings.TrimSpace(string(data))
	if err == nil && token == "" {
		err = errors.New("no token on standard input")
	}
	return token, err
}

func (a *app) remoteList() error {
	file, err := a.paths.loadRemotes()
	if err != nil {
		return err
	}
	for _, name := range slices.Sorted(maps.Keys(file.Remotes)) {
		r := file.Remotes[name]
		mark := " "
		if name == file.Default {
			mark = "*"
		}
		_, _ = fmt.Fprintf(a.io.Out, "%s %s\t%s\n", mark, name, r.URL)
	}
	return nil
}

func (a *app) remoteRemove(ctx context.Context, args []string) error {
	if len(args) != 1 {
		return errUsage
	}
	file, err := a.paths.loadRemotes()
	if err != nil {
		return err
	}
	if _, ok := file.Remotes[args[0]]; !ok {
		return fmt.Errorf("no remote %q", args[0])
	}
	delete(file.Remotes, args[0])
	if file.Default == args[0] {
		file.Default = ""
	}
	return a.paths.saveRemotes(ctx, file)
}
