package client

import (
	"context"
	"net/http"
	"net/url"

	"github.com/cirocosta/ev/sdk/go/api"
)

// ProviderSettings reads the executing machine's nonsecret provider settings.
func (c *Client) ProviderSettings(ctx context.Context) (api.ProviderSettings, error) {
	var out api.ProviderSettings
	err := c.call(ctx, http.MethodGet, "/v1/provider-settings", nil, &out)
	return out, err
}

// SaveProviderSettings replaces local machine configuration at revision.
func (c *Client) SaveProviderSettings(
	ctx context.Context,
	revision string,
	config api.ProviderConfig,
) (api.ProviderSettings, error) {
	var out api.ProviderSettings
	err := c.call(
		ctx,
		http.MethodPut,
		"/v1/provider-settings",
		api.ProviderSettingsRequest{Revision: revision, Config: config},
		&out,
	)
	return out, err
}

// SaveProviderDefaults changes role assignments without changing connections.
func (c *Client) SaveProviderDefaults(
	ctx context.Context,
	revision string,
	defaults api.ProviderDefaults,
) (api.ProviderSettings, error) {
	var out api.ProviderSettings
	err := c.call(
		ctx,
		http.MethodPut,
		"/v1/provider-defaults",
		api.ProviderDefaultsRequest{Revision: revision, Defaults: defaults},
		&out,
	)
	return out, err
}

// SetProviderAuth selects key, auto, or logged-out auth on the local machine.
func (c *Client) SetProviderAuth(
	ctx context.Context,
	revision, id, source, key string,
) (api.ProviderSettings, error) {
	var out api.ProviderSettings
	err := c.call(
		ctx,
		http.MethodPost,
		"/v1/provider-settings/"+url.PathEscape(id)+"/key",
		api.ProviderKeyRequest{Revision: revision, Source: source, Key: key},
		&out,
	)
	return out, err
}

// DeleteProviderAuth selects logged-out auth, suppressing credential fallback.
func (c *Client) DeleteProviderAuth(
	ctx context.Context,
	revision, id string,
) (api.ProviderSettings, error) {
	var out api.ProviderSettings
	err := c.call(
		ctx,
		http.MethodDelete,
		"/v1/provider-settings/"+url.PathEscape(id)+"/key",
		api.ProviderKeyRequest{Revision: revision},
		&out,
	)
	return out, err
}
