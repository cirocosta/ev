package client

import (
	"bytes"
	"encoding/json"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/sdk/go/api"
)

// mixed server values retain private construction state and encode directly.
func TestPublicWireValuesMatchServerEncoding(t *testing.T) {
	at := time.Date(2026, 10, 23, 12, 0, 0, 123, time.UTC)
	empty := ""
	info := session.Info{
		ID: strings.Repeat(
			"a",
			32,
		),
		Cwd:       "/work",
		SourceSeq: 99,
		Title:     "title",
		Status:    session.StatusIdle,
		Created:   at,
		Updated:   at,
		Meta: &event.Meta{
			Title: &event.Edited{Text: "title"},
		},
		Plan: &session.PlanProgress{Title: "plan", Steps: []event.Step{}},
		Workspace: &event.WorkspaceIntent{
			ID:   strings.Repeat("a", 32),
			Path: "/work",
		},
		Provisioning: &event.WorkspaceState{Ready: true, Commit: strings.Repeat("b", 40)},
	}
	request := session.ProjectRequest{
		ID:              info.ID,
		Alias:           "project",
		Base:            &empty,
		Repository:      "github.com/example/repo",
		EndpointHash:    "hash",
		ResolveSettings: func() (event.Settings, error) { return event.Settings{}, nil },
	}
	cases := []struct {
		name           string
		server, public any
	}{
		{"empty session", session.Info{}, &api.SessionInfo{}},
		{"session", info, &api.SessionInfo{}},
		{
			"project request",
			server.ProjectCreateRequest{ProjectRequest: request, Env: []string{"KEY=value"}},
			&api.ProjectCreateRequest{},
		},
		{"project result", server.ProjectFrame{Type: "result", Result: &info}, &api.ProjectFrame{}},
		{
			"project catalog",
			server.ConfiguredProject{
				Alias: "project",
				Definition: project.Definition{
					Repository: "github.com/example/repo",
					BaseBranch: "main",
				},
				RepositoryKey: "github.com/example/repo",
				EndpointHash:  "hash",
			},
			&api.ConfiguredProject{},
		},
		{
			"mcp catalog",
			server.MCPList{
				Servers: []mcp.Entry{
					{
						Name:      "local",
						Transport: "stdio",
						Server: mcp.Server{
							Command: "private-command",
							Env:     map[string]string{"SECRET": "private-value"},
						},
					},
				},
			},
			&api.MCPList{},
		},
		{"null mcp arrays", server.MCPList{}, &api.MCPList{}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			want, err := json.Marshal(tc.server)
			if err != nil {
				t.Fatal(err)
			}
			if err := json.Unmarshal(want, tc.public); err != nil {
				t.Fatal(err)
			}
			got, err := json.Marshal(tc.public)
			if err != nil {
				t.Fatal(err)
			}
			if !bytes.Equal(got, want) {
				t.Fatalf("public JSON differs\nserver: %s\npublic: %s", want, got)
			}
			if bytes.Contains(got, []byte("private-")) ||
				bytes.Contains(got, []byte("SourceSeq")) ||
				bytes.Contains(got, []byte("resolve_settings")) {
				t.Fatalf("private server value leaked: %s", got)
			}
		})
	}
}

func TestPublicMixedWireFieldsStayInSync(t *testing.T) {
	cases := []struct{ server, public any }{
		{session.Info{}, api.SessionInfo{}},
		{session.ProjectRequest{}, api.ProjectRequest{}},
		{server.ProjectFrame{}, api.ProjectFrame{}},
		{server.ConfiguredProject{}, api.ConfiguredProject{}},
		{mcp.Entry{}, api.MCPEntry{}},
		{server.MCPList{}, api.MCPList{}},
	}
	for _, tc := range cases {
		left, right := wireFields(reflect.TypeOf(tc.server)), wireFields(reflect.TypeOf(tc.public))
		if !reflect.DeepEqual(left, right) {
			t.Errorf("wire fields differ: %T %v; %T %v", tc.server, left, tc.public, right)
		}
	}
}

func wireFields(typ reflect.Type) map[string]string {
	fields := map[string]string{}
	for f := range typ.Fields() {
		if !f.IsExported() {
			continue
		}
		tag := f.Tag.Get("json")
		if tag == "-" {
			continue
		}
		name, options, _ := strings.Cut(tag, ",")
		if f.Anonymous && name == "" {
			for key, value := range wireFields(f.Type) {
				fields[key] = value
			}
			continue
		}
		if name == "" {
			name = f.Name
		}
		fields[name] = f.Type.Kind().String() + "," + options
	}
	return fields
}
