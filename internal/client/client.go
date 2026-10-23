// Package client retains root integration compatibility with the public SDK.
package client

import (
	sdk "github.com/cirocosta/ev/sdk/go"
	"github.com/cirocosta/ev/sdk/go/api"
)

type (
	// Client connects one caller to an ev server.
	Client = sdk.Client
	// Error is a request the server refused.
	Error = sdk.Error
	// FollowOptions selects a resumable session stream.
	FollowOptions = sdk.FollowOptions
)

// Socket connects to a local server.
func Socket(path, id string) *Client { return sdk.Socket(path, id) }

// Remote connects directly to an HTTP server with a scoped token.
func Remote(rawURL, token, id string) (*Client, error) { return sdk.Remote(rawURL, token, id) }

// Machine connects to a trusted discovery endpoint.
func Machine(m api.Machine, id string) (*Client, error) { return sdk.Machine(m, id) }

// IsCode reports whether the server refused a request with code.
func IsCode(err error, code string) bool { return sdk.IsCode(err, code) }
