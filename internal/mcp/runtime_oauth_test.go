package mcp

import (
	"context"
	"encoding/json"
	"testing"
	"time"
)

func writeRuntimeCredential(t *testing.T, c Config, entry Entry, login string) {
	t.Helper()
	auth := Auth{Config: c}
	ctx := context.Background()
	path, lock, err := auth.authLock(ctx, entry)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = lock.Close() }()
	record := oauthRecord{
		LoginID:     login,
		Binding:     authBinding(entry.Server),
		ClientID:    "fixture",
		Issuer:      entry.Server.URL,
		TokenURL:    entry.Server.URL + "/token",
		AccessToken: "private-fixture-token",
		ExpiresAt:   time.Now().Add(time.Hour),
	}
	if err = saveJSON(ctx, path, record); err != nil {
		t.Fatal(err)
	}
}

func TestRuntimeOAuthIdentityChangesAfterSelection(t *testing.T) {
	for _, mode := range []string{"relogin", "logout"} {
		t.Run(mode, func(t *testing.T) {
			original, c, _, calls := runtimeFixture(t)
			_ = original.Close()
			ctx := context.Background()
			entries, err := c.List(ctx)
			if err != nil {
				t.Fatal(err)
			}
			server := entries[0].Server
			server.OAuth = &OAuthConfig{}
			if err = c.Save(ctx, "fixture", server); err != nil {
				t.Fatal(err)
			}
			entries, err = c.List(ctx)
			if err != nil {
				t.Fatal(err)
			}
			entry := entries[0]
			writeRuntimeCredential(t, c, entry, "first-login")
			m, err := Open(ctx, c, nil, nil)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = m.Close() }()
			spec, err := m.Select(ctx, "fixture", "echo")
			if err != nil {
				t.Fatal(err)
			}
			m.Definitions()
			if mode == "relogin" {
				writeRuntimeCredential(t, c, entry, "second-login")
			} else {
				auth := Auth{Config: c}
				if err = auth.Logout(ctx, "fixture"); err != nil {
					t.Fatal(err)
				}
			}
			if _, _, err = m.Call(ctx, spec.Name, json.RawMessage(`{}`)); err == nil {
				t.Fatal("changed OAuth identity accepted")
			}
			if calls.Load() != 0 {
				t.Fatal("changed identity dispatched effect")
			}
		})
	}
}
