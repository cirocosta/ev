package client

import (
	"context"
	"net/http"
	"net/url"

	"github.com/cirocosta/ev/internal/providerconfig"
	"github.com/cirocosta/ev/internal/server"
)

// ProviderSettings reads the executing machine's nonsecret provider settings.
func (c *Client) ProviderSettings(ctx context.Context) (server.ProviderSettings, error) {
	var out server.ProviderSettings
	err := c.call(ctx, http.MethodGet, "/v1/provider-settings", nil, &out)
	return out, err
}

// SaveProviderSettings replaces local machine configuration at revision.
func (c *Client) SaveProviderSettings(
	ctx context.Context,
	revision string,
	config providerconfig.Config,
) (server.ProviderSettings, error) {
	var out server.ProviderSettings
	err := c.call(
		ctx,
		http.MethodPut,
		"/v1/provider-settings",
		server.ProviderSettingsRequest{Revision: revision, Config: config},
		&out,
	)
	return out, err
}

// SaveProviderDefaults changes role assignments without changing connections.
func (c *Client) SaveProviderDefaults(
	ctx context.Context,
	revision string,
	defaults providerconfig.Defaults,
) (server.ProviderSettings, error) {
	var out server.ProviderSettings
	err := c.call(
		ctx,
		http.MethodPut,
		"/v1/provider-defaults",
		server.ProviderDefaultsRequest{Revision: revision, Defaults: defaults},
		&out,
	)
	return out, err
}

// SetProviderAuth selects key, auto, or logged-out auth on the local machine.
func (c *Client) SetProviderAuth(
	ctx context.Context,
	revision, id, source, key string,
) (server.ProviderSettings, error) {
	var out server.ProviderSettings
	err := c.call(
		ctx,
		http.MethodPost,
		"/v1/provider-settings/"+url.PathEscape(id)+"/key",
		server.ProviderKeyRequest{Revision: revision, Source: source, Key: key},
		&out,
	)
	return out, err
}

// DeleteProviderAuth selects logged-out auth, suppressing credential fallback.
func (c *Client) DeleteProviderAuth(
	ctx context.Context,
	revision, id string,
) (server.ProviderSettings, error) {
	var out server.ProviderSettings
	err := c.call(
		ctx,
		http.MethodDelete,
		"/v1/provider-settings/"+url.PathEscape(id)+"/key",
		server.ProviderKeyRequest{Revision: revision},
		&out,
	)
	return out, err
}
