package cli

import (
	"cmp"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"text/tabwriter"
	"time"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

// create starts a session on t as o describes.
func (a *app) create(ctx context.Context, t target, o *options) (session.Info, error) {
	request := server.CreateRequest{
		ID:          event.NewID(),
		Model:       o.model,
		Effort:      o.effort,
		Permissions: o.permissions,
	}
	cwd, err := a.cwd(t, o)
	if err != nil {
		return session.Info{}, err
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
// "last" for the latest open session in the session directory.
func (a *app) find(ctx context.Context, t target, o *options, ref string) (session.Info, error) {
	infos, err := t.client.List(ctx)
	if err != nil {
		return session.Info{}, err
	}
	if ref == "last" || ref == "" {
		return a.findLast(t, o, infos)
	}
	var matches []session.Info
	for _, info := range infos {
		if strings.HasPrefix(info.ID, ref) {
			matches = append(matches, info)
		}
	}
	switch {
	case len(matches) == 1:
		return matches[0], nil
	case len(matches) > 1:
		return session.Info{}, fmt.Errorf(
			"%q matches %d sessions; give more of the id",
			ref,
			len(matches),
		)
	}
	return session.Info{}, fmt.Errorf("no session %q on the %s", ref, t.label())
}

func (a *app) findLast(t target, o *options, infos []session.Info) (session.Info, error) {
	cwd, err := a.cwd(t, o)
	if err != nil {
		return session.Info{}, err
	}
	for _, info := range infos {
		if info.Status != session.StatusClosed && (cwd == "" || info.Cwd == cwd) {
			return info, nil
		}
	}
	return session.Info{}, fmt.Errorf(
		"no open session in %s on the %s",
		cmp.Or(cwd, "its directory"),
		t.label(),
	)
}

func (a *app) sessions(ctx context.Context, args []string) error {
	var o options
	if _, err := a.parse("sessions", args, &o, nil); err != nil {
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
	return writeSessions(a.io.Out, infos)
}

func writeSessions(out io.Writer, infos []session.Info) error {
	w := tabwriter.NewWriter(out, 0, 4, 2, ' ', 0)
	_, _ = fmt.Fprintln(w, "ID\tSTATUS\tUPDATED\tDIRECTORY\tTITLE")
	for _, info := range infos {
		_, _ = fmt.Fprintf(w, "%s\t%s\t%s\t%s\t%s\n",
			info.ID[:12], info.Status, ago(info.Updated), info.Cwd, info.Title)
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
	rest, err := a.parse("close", args, &o, nil)
	if err != nil {
		return err
	}
	if len(rest) != 1 {
		return errUsage
	}
	t, err := a.connect(ctx, &o)
	if err != nil {
		return err
	}
	info, err := a.find(ctx, t, &o, rest[0])
	if err != nil {
		return err
	}
	// closing from the command line is a deliberate act: take control.
	if err := t.client.Claim(ctx, info.ID); err != nil {
		return err
	}
	return t.client.Close(ctx, info.ID)
}

func (a *app) remote(_ context.Context, args []string) error {
	if len(args) == 0 {
		return errUsage
	}
	switch args[0] {
	case "add":
		return a.remoteAdd(args[1:])
	case "list":
		return a.remoteList()
	case "remove":
		return a.remoteRemove(args[1:])
	}
	return errUsage
}

func (a *app) remoteAdd(args []string) error {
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
	return a.paths.saveRemotes(file)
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
	for name, r := range file.Remotes {
		mark := " "
		if name == file.Default {
			mark = "*"
		}
		_, _ = fmt.Fprintf(a.io.Out, "%s %s\t%s\n", mark, name, r.URL)
	}
	return nil
}

func (a *app) remoteRemove(args []string) error {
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
	return a.paths.saveRemotes(file)
}
