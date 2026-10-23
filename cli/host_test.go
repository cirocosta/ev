package cli

import (
	"bytes"
	"context"
	"path/filepath"
	"strings"
	"testing"
)

func hostStreams(t *testing.T) (IO, *bytes.Buffer, map[string]string) {
	t.Helper()
	dir := t.TempDir()
	env := map[string]string{
		"EV_STATE": dir, "EV_HOME": filepath.Join(dir, "profile"),
		"CODEX_HOME": filepath.Join(dir, "codex"),
	}
	out := &bytes.Buffer{}
	return IO{Out: out, Err: out, Getenv: func(key string) string { return env[key] }}, out, env
}

func TestServeHookKeepsFlagPresenceAndInvocation(t *testing.T) {
	for _, tc := range []struct {
		name string
		args []string
		want *bool
	}{
		{name: "omitted"},
		{name: "disabled", args: []string{"--tailscale=false"}, want: new(false)},
		{name: "enabled", args: []string{"--tailscale"}, want: new(true)},
	} {
		t.Run(tc.name, func(t *testing.T) {
			streams, out, env := hostStreams(t)
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			called := false
			hooks := Host{
				Serve: func(got context.Context, local LocalContext, opts ServeOptions) error {
					called = true
					if got != ctx || local.State != env["EV_STATE"] ||
						local.ConfigDir != env["EV_HOME"] || local.CodexHome != env["CODEX_HOME"] ||
						local.IO.Out != streams.Out || local.IO.Getenv("EV_HOME") != env["EV_HOME"] ||
						local.Version != "test" || local.Build != buildID("test") ||
						local.WorkerBundleID != "bundle" || !filepath.IsAbs(local.UserHome) {
						t.Fatalf("changed invocation: %+v", local)
					}
					if opts.Listen != "127.0.0.1:9876" ||
						(opts.Tailscale == nil) != (tc.want == nil) {
						t.Fatalf("flags = %+v", opts)
					}
					if tc.want != nil && *opts.Tailscale != *tc.want {
						t.Fatalf("tailscale = %v, want %v", *opts.Tailscale, *tc.want)
					}
					return nil
				},
			}
			args := append([]string{"serve", "--listen", "127.0.0.1:9876"}, tc.args...)
			if code := RunWithHost(
				ctx,
				args,
				streams,
				"test",
				"bundle",
				hooks,
			); code != 0 || !called ||
				out.Len() != 0 {
				t.Fatalf("exit %d, called %v: %s", code, called, out)
			}
		})
	}
}

func TestHostCommandsRejectInvalidArgumentsBeforeHooks(t *testing.T) {
	for _, args := range [][]string{
		{"serve", "--unknown"},
		{"dictate"},
		{"dictate", "--stdio", "extra"},
		{"mcp", "auth", "test", "--remote", "other"},
	} {
		t.Run(strings.Join(args, " "), func(t *testing.T) {
			streams, _, _ := hostStreams(t)
			called := false
			hooks := Host{
				Serve:   func(context.Context, LocalContext, ServeOptions) error { called = true; return nil },
				Dictate: func(context.Context, LocalContext) error { called = true; return nil },
				MCPAuth: func(context.Context, LocalContext, MCPAuthOptions) error { called = true; return nil },
			}
			if code := RunWithHost(
				t.Context(),
				args,
				streams,
				"test",
				"",
				hooks,
			); code == 0 ||
				called {
				t.Fatalf("exit %d, invoked host %v", code, called)
			}
		})
	}
}

func TestMissingHostOnlyRefusesLocalCapabilities(t *testing.T) {
	for _, args := range [][]string{{"serve"}, {"dictate", "--stdio"}, {"mcp", "auth", "test"}} {
		streams, out, _ := hostStreams(t)
		if code := Run(
			t.Context(),
			args,
			streams,
			"test",
		); code != 1 ||
			!strings.Contains(out.String(), "requires the bundled ev executable") {
			t.Fatalf("%v: exit %d: %s", args, code, out)
		}
	}
	streams, out, _ := hostStreams(t)
	if code := Run(
		t.Context(),
		[]string{"version"},
		streams,
		"test",
	); code != 0 ||
		out.String() != "ev test\n" {
		t.Fatalf("standalone version: exit %d: %s", code, out)
	}
}

func TestMCPAuthHookPreservesLocalFlow(t *testing.T) {
	for _, action := range []string{"auth", "logout"} {
		t.Run(action, func(t *testing.T) {
			streams, out, env := hostStreams(t)
			called := false
			hooks := Host{
				MCPAuth: func(_ context.Context, local LocalContext, options MCPAuthOptions) error {
					called = true
					if options.Action != action || options.Name != "fixture" ||
						options.Cwd != env["EV_HOME"] ||
						local.IO.Out != out {
						t.Fatalf("changed local auth: %+v, %+v", options, local)
					}
					if action == "auth" {
						return options.OpenURL("https://example.test/login")
					}
					return nil
				},
			}
			args := []string{"mcp", action, "fixture", "--cwd", env["EV_HOME"]}
			if code := RunWithHost(
				t.Context(),
				args,
				streams,
				"test",
				"",
				hooks,
			); code != 0 ||
				!called {
				t.Fatalf("exit %d, called %v: %s", code, called, out)
			}
			if action == "auth" &&
				(!strings.Contains(out.String(), "https://example.test/login") || !strings.Contains(out.String(), "Signed in to fixture.\n")) {
				t.Fatalf("missing auth output: %s", out)
			}
			if action == "logout" && out.Len() != 0 {
				t.Fatalf("logout output: %s", out)
			}
		})
	}
}

func TestDictateHookPreservesCancellation(t *testing.T) {
	streams, _, _ := hostStreams(t)
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	hooks := Host{Dictate: func(got context.Context, local LocalContext) error {
		if got != ctx || local.IO.Out != streams.Out {
			t.Fatal("dictation lost the invocation")
		}
		return got.Err()
	}}
	if code := RunWithHost(
		ctx,
		[]string{"dictate", "--stdio"},
		streams,
		"test",
		"",
		hooks,
	); code != 130 {
		t.Fatalf("cancellation exit = %d", code)
	}
}
