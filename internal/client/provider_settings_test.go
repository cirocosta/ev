package client

import (
	"context"
	"net/http/httptest"
	"testing"

	"github.com/cirocosta/ev/internal/providerconfig"
	"github.com/cirocosta/ev/internal/server"
)

func TestProviderSettingsClient(t *testing.T) {
	config := providerconfig.Config{
		Connections: []providerconfig.Connection{
			{ID: "chat", Name: "Chat", Adapter: "chat", BaseURL: "https://example.com/v1"},
		},
		Defaults: providerconfig.Defaults{
			Work: providerconfig.Assignment{Connection: "chat", Model: "custom", Enabled: true},
		},
	}
	store := providerconfig.New(t.TempDir(), t.TempDir(), func(string) string { return "" }, config)
	ts := httptest.NewServer(server.Handler(server.Config{ProviderSettings: store}, true, ""))
	defer ts.Close()
	c, err := Remote(ts.URL, "", "test")
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	snap, err := c.ProviderSettings(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if !snap.CanManage || !snap.CanSetDefaults {
		t.Fatalf("permissions: %+v", snap)
	}
	config.Defaults.Work.Model = "new"
	saved, err := c.SaveProviderSettings(ctx, snap.Revision, config)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = c.SaveProviderDefaults(
		ctx,
		snap.Revision,
		config.Defaults,
	); !IsCode(
		err,
		server.CodeConflict,
	) {
		t.Fatalf("stale defaults: %v", err)
	}
	config.Defaults.Work.Model = "newer"
	saved, err = c.SaveProviderDefaults(ctx, saved.Revision, config.Defaults)
	if err != nil {
		t.Fatal(err)
	}
	auth, err := c.SetProviderAuth(ctx, saved.Revision, "chat", "key", "test-secret")
	if err != nil {
		t.Fatal(err)
	}
	if auth.Revision != saved.Revision || !auth.Providers[0].AuthConfigured {
		t.Fatalf("auth: %+v", auth)
	}
	auth, err = c.DeleteProviderAuth(ctx, saved.Revision, "chat")
	if err != nil {
		t.Fatal(err)
	}
	if auth.Providers[0].AuthConfigured {
		t.Fatal("delete left auth configured")
	}
	if _, err = c.SetProviderAuth(ctx, saved.Revision, "chat", "auto", ""); err != nil {
		t.Fatal(err)
	}
}
