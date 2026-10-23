package apicontract

import (
	"encoding/json"
	"fmt"
	"reflect"

	"github.com/cirocosta/ev/internal/server"
)

// Document returns the deterministic OpenAPI document. It performs no I/O.
func Document() ([]byte, error) {
	s := newSchemas()
	if _, err := s.of(reflect.TypeFor[server.ErrorBody](), false); err != nil {
		return nil, err
	}
	paths, err := documentPaths(s, operations())
	if err != nil {
		return nil, err
	}
	document := map[string]any{
		"openapi": "3.1.0",
		"info": map[string]any{
			"title": "ev HTTP API", "version": fmt.Sprint(server.API),
			"description": apiDescription,
		},
		"paths": paths,
		"components": map[string]any{
			"schemas": s.definitions,
			"securitySchemes": map[string]any{
				"bearerAuth": map[string]any{"type": "http", "scheme": "bearer"},
			},
		},
		"security": []any{map[string]any{"bearerAuth": []any{}}, map[string]any{}},
		"x-ev-transports": []string{
			"trusted local Unix socket",
			"token-authenticated HTTP(S)",
			"same-owner Tailscale HTTP",
		},
	}
	data, err := json.MarshalIndent(document, "", "  ")
	return append(data, '\n'), err
}

const apiDescription = `The CLI, native viewer and external integrations use this API.
Local access uses a private Unix socket. Network access requires a bearer token or an admitted same-owner tailnet identity; the empty security alternative represents transport admission, not anonymous network access.
Remote network requests carrying Origin are refused with 403 (browser requests are refused). This contract does not enable CORS or browser access to Unix sockets.
X-Ev-Client identifies control ownership only where an operation requires it. Local-only operations cannot be authorized by a remote bearer token.
JSON request bodies reject unknown fields unless an operation documents another decoder. Omitted request fields are not automatically required merely because responses emit them. Limits and state-dependent checks are documented alongside the operation.
Errors normally contain code and error. Typical statuses are 400 invalid, 401 unauthorized, 403 forbidden, 404 not_found, 409 conflict/busy/not_controller/cursor/similar, 410 closed, 413 attachment too large, 500 saved server failure, and 503 unavailable. Optional features can be absent.
Session, project, memory, notification and voice streams use newline-delimited JSON, not Server-Sent Events. Each content schema describes one line. See streaming.md for temporal behavior.
Unsigned sequence numbers are JSON numbers and may exceed JavaScript's exact integer range; integrations must preserve them losslessly.
This document is generated at build time from operation metadata and the Go wire types. No schema generation or validation runs in request handling.`

func documentPaths(s *schemas, ops []operation) (map[string]any, error) {
	paths := map[string]any{}
	seen := map[string]bool{}
	for _, o := range ops {
		if seen[o.id] {
			return nil, fmt.Errorf("duplicate operation ID %s", o.id)
		}
		seen[o.id] = true
		value, err := o.document(s)
		if err != nil {
			return nil, err
		}
		if err := addOperation(paths, o, value); err != nil {
			return nil, err
		}
	}
	return paths, nil
}

func addOperation(paths map[string]any, o operation, value map[string]any) error {
	path, ok := paths[o.path].(map[string]any)
	if !ok {
		path = map[string]any{}
		paths[o.path] = path
	}
	method := lowerMethod(o.method)
	if _, exists := path[method]; exists {
		return fmt.Errorf("duplicate operation %s %s", o.method, o.path)
	}
	path[method] = value
	return nil
}

func lowerMethod(method string) string {
	return map[string]string{"GET": "get", "POST": "post", "PUT": "put", "DELETE": "delete"}[method]
}
