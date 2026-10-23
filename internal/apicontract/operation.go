package apicontract

import (
	"fmt"
	"maps"
	"net/http"
	"reflect"
	"strings"
)

type parameter struct {
	name        string
	in          string
	description string
	required    bool
	value       schema
}

type operation struct {
	method       string
	path         string
	id           string
	summary      string
	request      reflect.Type
	response     reflect.Type
	requestMedia string
	media        string
	status       int
	client       bool
	local        bool
	capability   string
	optionalBody bool
	required     []string
	parameters   []parameter
	constraints  map[string]schema
	description  string
	plain404     bool
	cache        bool
	jsonText     bool
	alternatives []reflect.Type
}

func jsonOperation(method, path, id, summary string, request, response any) operation {
	return operation{
		method: method, path: path, id: id, summary: summary,
		request: reflect.TypeOf(request), response: reflect.TypeOf(response),
		requestMedia: "application/json", media: "application/json", status: http.StatusOK,
	}
}

func (o operation) document(s *schemas) (map[string]any, error) {
	responses, err := o.responses(s)
	if err != nil {
		return nil, err
	}
	out := map[string]any{
		"operationId": o.id, "summary": o.summary, "responses": responses,
		"description": o.description,
		"x-ev-access": map[string]any{"localOnly": o.local, "clientHeaderRequired": o.client},
	}
	if o.capability != "" {
		out["x-ev-capability"] = o.capability
	}
	if o.local {
		out["security"] = []any{}
	}
	out["parameters"] = o.parameterDocuments()
	if o.request != nil || o.requestMedia != "application/json" {
		body, err := o.requestDocument(s)
		if err != nil {
			return nil, err
		}
		out["requestBody"] = body
	}
	return out, nil
}

func (o operation) parameterDocuments() []any {
	out := []any{}
	for _, part := range strings.Split(o.path, "/") {
		if strings.HasPrefix(part, "{") {
			out = append(out, parameterDocument(parameter{
				name:     strings.Trim(part, "{}"),
				in:       "path",
				required: true,
				value: schema{
					"type": "string",
				},
				description: "Exact resource identifier on the executing server.",
			}))
		}
	}
	if o.client {
		out = append(out, parameterDocument(parameter{
			name:     "X-Ev-Client",
			in:       "header",
			required: true,
			value: schema{
				"type":      "string",
				"minLength": 1,
			},
			description: "Stable identifier of this client instance.",
		}))
	}
	for _, p := range o.parameters {
		out = append(out, parameterDocument(p))
	}
	return out
}

func parameterDocument(p parameter) map[string]any {
	return map[string]any{
		"name": p.name, "in": p.in, "required": p.required,
		"description": p.description, "schema": p.value,
	}
}

func (o operation) requestDocument(s *schemas) (map[string]any, error) {
	value := schema{"type": "string", "format": "binary"}
	if o.request != nil {
		var err error
		value, err = s.of(o.request, true)
		if err != nil {
			return nil, fmt.Errorf("%s request: %w", o.id, err)
		}
		value = o.requestConstraints(value)
	}
	return map[string]any{
		"required": !o.optionalBody,
		"content":  map[string]any{o.requestMedia: map[string]any{"schema": value}},
	}, nil
}

func (o operation) requestConstraints(value schema) schema {
	if len(o.required) == 0 && len(o.constraints) == 0 {
		return value
	}
	constraints := schema{"type": "object"}
	if len(o.required) > 0 {
		constraints["required"] = o.required
	}
	properties := maps.Clone(o.constraints)
	if properties == nil {
		properties = map[string]schema{}
	}
	for _, name := range o.required {
		if properties[name] == nil {
			properties[name] = nonemptyString()
		}
	}
	if len(properties) > 0 {
		constraints["properties"] = properties
	}
	return schema{"allOf": []schema{value, constraints}}
}

func (o operation) responses(s *schemas) (map[string]any, error) {
	value := schema{"type": "string", "format": "binary"}
	if o.response != nil {
		var err error
		value, err = s.of(o.response, false)
		if err != nil {
			return nil, fmt.Errorf("%s response: %w", o.id, err)
		}
	}
	value, err := o.responseVariants(s, value)
	if err != nil {
		return nil, err
	}
	content := map[string]any{o.media: map[string]any{"schema": value}}
	if o.jsonText {
		content["text/plain"] = map[string]any{
			"schema": schema{
				"type":             "string",
				"contentMediaType": "application/json",
				"contentSchema":    value,
			},
		}
	}
	out := map[string]any{
		fmt.Sprint(o.status): map[string]any{
			"description": http.StatusText(o.status),
			"content":     content,
		},
		"default": errorResponse("Operation refused; inspect the stable error code and message."),
		"401": errorResponse(
			"Network caller did not supply a valid token or admitted tailnet identity.",
		),
		"403": errorResponse(
			"Network Origin requests are refused; this operation may also require the local socket.",
		),
	}
	if o.plain404 {
		out["404"] = map[string]any{
			"description": "Feature unavailable on this server.",
			"content": map[string]any{
				"text/plain": map[string]any{"schema": schema{"type": "string"}},
			},
		}
	}
	if o.cache {
		out["304"] = map[string]any{
			"description": "The supplied ETag still names the current representation.",
		}
	}
	return out, nil
}

func errorResponse(description string) map[string]any {
	return map[string]any{
		"description": description,
		"content": map[string]any{
			"application/json": map[string]any{"schema": reference("api.ErrorBody")},
		},
	}
}

func query(name, description string) parameter {
	return parameter{
		name:        name,
		in:          "query",
		description: description,
		value:       schema{"type": "string"},
	}
}

func (o operation) responseVariants(s *schemas, value schema) (schema, error) {
	if len(o.alternatives) == 0 {
		return value, nil
	}
	choices := []schema{}
	for _, t := range o.alternatives {
		item, err := s.of(t, false)
		if err != nil {
			return nil, err
		}
		choices = append(choices, schema{"allOf": []schema{item, voiceDiscriminator(t)}})
	}
	return schema{"oneOf": choices}, nil
}

func nonemptyString() schema { return schema{"type": "string", "minLength": 1} }
