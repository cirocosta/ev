package mcp

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"strings"
	"testing"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/llm"
)

func searchFixture(t *testing.T, catalogs map[string][]*sdk.Tool) *Manager {
	t.Helper()
	config := Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	for name, tools := range catalogs {
		server := sdk.NewServer(&sdk.Implementation{Name: name, Version: "1"}, nil)
		for _, tool := range tools {
			server.AddTool(
				tool,
				func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
					t.Error("search invoked a tool")
					return &sdk.CallToolResult{}, nil
				},
			)
		}
		httpServer := httptest.NewServer(
			sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return server }, nil),
		)
		t.Cleanup(httpServer.Close)
		if err := config.Save(
			t.Context(),
			name,
			Server{Transport: "http", URL: httpServer.URL},
		); err != nil {
			t.Fatal(err)
		}
	}
	manager := New(config, os.Environ(), os.Getenv)
	t.Cleanup(func() { _ = manager.Close() })
	return manager
}

func searchTool(name, description string) *sdk.Tool {
	return &sdk.Tool{
		Name:        name,
		Description: description,
		InputSchema: json.RawMessage(`{"type":"object"}`),
	}
}

func searchNames(t *testing.T, manager *Manager, query string) []string {
	t.Helper()
	matches, err := manager.Search(t.Context(), query)
	if err != nil {
		t.Fatal(err)
	}
	names := []string{}
	for _, match := range matches {
		names = append(names, match.Server+"/"+match.RemoteName)
	}
	if len(manager.Definitions()) != 0 {
		t.Fatal("search activated schemas")
	}
	return names
}

func TestSearchWords(t *testing.T) {
	property := searchTool("lookup", "Retrieve a record")
	property.InputSchema = json.RawMessage(
		`{"type":"object","properties":{"issueKey":{"type":"string"},"payload":{"type":"object","properties":{"secretNested":{"type":"string"}},"description":"hiddenValue"}}}`,
	)
	manager := searchFixture(t, map[string][]*sdk.Tool{"github": {
		searchTool("listPullRequests", "Find open reviews"),
		searchTool("getHTTPResponse", "Inspect status"),
		searchTool("caféÜberblick", "Résumé"),
		property,
	}})
	for _, tc := range []struct {
		query string
		want  []string
	}{
		{"pull requests", []string{"github/listPullRequests"}},
		{"reviews pull", []string{"github/listPullRequests"}},
		{"HTTP response", []string{"github/getHTTPResponse"}},
		{"ISSUE key", []string{"github/lookup"}},
		{"CAFÉ résumé", []string{"github/caféÜberblick"}},
		{"secretNested", []string{}},
		{"hiddenValue", []string{}},
		{"unmatched", []string{}},
		{"!!!", []string{}},
	} {
		t.Run(tc.query, func(t *testing.T) {
			if got := searchNames(t, manager, tc.query); !reflect.DeepEqual(got, tc.want) {
				t.Fatalf("search %q = %v, want %v", tc.query, got, tc.want)
			}
		})
	}
}

func TestSearchRanksGloballyBeforeBudget(t *testing.T) {
	catalogs := map[string][]*sdk.Tool{
		"aaa": {},
		"zzz": {searchTool("needle", "Find the rare target")},
	}
	for i := range 100 {
		catalogs["aaa"] = append(
			catalogs["aaa"],
			searchTool(fmt.Sprintf("tool_%03d", i), "common "+strings.Repeat("padding ", 40)),
		)
	}
	manager := searchFixture(t, catalogs)
	matches, err := manager.Search(t.Context(), "common needle")
	if err != nil {
		t.Fatal(err)
	}
	if len(matches) == 0 || matches[0].Server != "zzz" || matches[0].RemoteName != "needle" {
		t.Fatalf("rare match on last server did not rank first: %v", matches)
	}
	encoded, err := json.Marshal(matches)
	if err != nil || len(encoded) > 16<<10 {
		t.Fatalf("budget: %d bytes, %v", len(encoded), err)
	}
}

func TestSearchExactNameAndStableTies(t *testing.T) {
	manager := searchFixture(t, map[string][]*sdk.Tool{
		"aaa": {searchTool("getIssue", "get issue"), searchTool("getProject", "get issue")},
		"zzz": {searchTool("getJiraIssue", strings.Repeat("long documentation ", 200))},
	})
	for range 10 {
		got := searchNames(t, manager, "getJiraIssue")
		if len(got) != 3 || got[0] != "zzz/getJiraIssue" {
			t.Fatalf("exact name not first: %v", got)
		}
	}
	ties := searchFixture(t, map[string][]*sdk.Tool{
		"bbb": {searchTool("two", "equal")},
		"aaa": {searchTool("two", "equal"), searchTool("one", "equal")},
	})
	want := []string{"aaa/one", "aaa/two", "bbb/two"}
	for _, query := range []string{"equal", "", " \t\n"} {
		for range 10 {
			if got := searchNames(t, ties, query); !reflect.DeepEqual(got, want) {
				t.Fatalf("query %q = %v, want %v", query, got, want)
			}
		}
	}
}

func TestSearchSkipsOversizedResult(t *testing.T) {
	manager := searchFixture(t, map[string][]*sdk.Tool{"fixture": {
		searchTool("aaa", strings.Repeat("\"", 9<<10)),
		searchTool("bbb", "small"),
	}})
	matches, err := manager.Search(t.Context(), "")
	if err != nil || len(matches) != 1 || matches[0].RemoteName != "bbb" {
		t.Fatalf("matches = %v, %v", matches, err)
	}
	encoded, _ := json.Marshal(matches)
	if len(encoded) > 16<<10 {
		t.Fatalf("array exceeds budget: %d", len(encoded))
	}
}

func TestSearchCatalogRefresh(t *testing.T) {
	manager, _, server, _ := runtimeFixture(t)
	if got := searchNames(t, manager, "echo"); len(got) != 1 {
		t.Fatal(got)
	}
	server.RemoveTools("echo")
	server.AddTool(
		searchTool("listPullRequests", "Review changes"),
		func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
			return &sdk.CallToolResult{}, nil
		},
	)
	manager.markDirty("fixture")
	if got := searchNames(
		t,
		manager,
		"pull requests",
	); !reflect.DeepEqual(
		got,
		[]string{"fixture/listPullRequests"},
	) {
		t.Fatal(got)
	}
	if got := searchNames(t, manager, "echo"); len(got) != 0 {
		t.Fatal(got)
	}
}

func TestSearchTokens(t *testing.T) {
	for _, tc := range []struct {
		input string
		want  []string
	}{
		{"getHTTPResponse HTTPServer issue_id", []string{"get", "http", "response", "http", "server", "issue", "id"}},
		{"v2 get2FA 123", []string{"v2", "get2fa", "123"}},
		{"caféÜberblick 東京", []string{"café", "überblick", "東京"}},
		{" -- !!! ", []string{}},
	} {
		t.Run(tc.input, func(t *testing.T) {
			if got := searchTokens(tc.input); !reflect.DeepEqual(got, tc.want) {
				t.Fatalf("tokens = %v, want %v", got, tc.want)
			}
		})
	}
}

func TestSearchLengthNormalization(t *testing.T) {
	manager := searchFixture(t, map[string][]*sdk.Tool{"fixture": {
		searchTool("aaa", "target "+strings.Repeat("unrelated ", 100)),
		searchTool("zzz", "target"),
	}})
	want := []string{"fixture/zzz", "fixture/aaa"}
	if got := searchNames(t, manager, "target"); !reflect.DeepEqual(got, want) {
		t.Fatalf("rank = %v, want %v", got, want)
	}
}

func TestSearchRepeatedQueryTerms(t *testing.T) {
	documents := []searchDocument{
		{match: Match{RemoteName: "a"}, terms: map[string]int{"target": 2}, length: 2},
		{match: Match{RemoteName: "b"}, terms: map[string]int{"target": 1}, length: 1},
	}
	once := rankDocuments(append([]searchDocument(nil), documents...), "target")
	twice := rankDocuments(append([]searchDocument(nil), documents...), "target target")
	for i := range once {
		if once[i].score <= 0 || twice[i].score != 2*once[i].score {
			t.Fatalf("scores = %v, %v", once, twice)
		}
	}
	if got := searchMatches(
		[]searchDocument{{match: Match{RemoteName: "!!!"}}},
		"!!!",
	); len(
		got,
	) != 0 {
		t.Fatal(got)
	}
}

func TestSearchPropertyShapes(t *testing.T) {
	for _, properties := range []string{"null", "[]", `"ignored"`, `{}`} {
		t.Run(properties, func(t *testing.T) {
			raw := json.RawMessage(`{"type":"object","properties":` + properties + `}`)
			if got := searchProperties(raw); got != "" {
				t.Fatalf("properties = %q", got)
			}
		})
	}
}

func TestSearchBudgetBoundary(t *testing.T) {
	for _, extra := range []int{0, 1} {
		t.Run(fmt.Sprint(extra), func(t *testing.T) {
			documents := []searchDocument{
				{match: Match{Server: "fixture", RemoteName: "a", Description: "<&\"\n"}},
				{match: Match{Server: "fixture", RemoteName: "b"}},
			}
			encoded, _ := json.Marshal([]Match{documents[0].match, documents[1].match})
			documents[0].match.Description += strings.Repeat("x", searchBudget-len(encoded)+extra)
			got := boundedMatches(documents)
			data, _ := json.Marshal(got)
			if extra == 0 && (len(got) != 2 || len(data) != searchBudget) {
				t.Fatalf("exact boundary = %d items, %d bytes", len(got), len(data))
			}
			if extra == 1 && (len(got) != 1 || len(data) > searchBudget) {
				t.Fatalf("over boundary = %d items, %d bytes", len(got), len(data))
			}
		})
	}
}

func TestSearchExcludesChangedPeer(t *testing.T) {
	manager := searchFixture(t, map[string][]*sdk.Tool{
		"aaa": {searchTool("listPullRequests", "review")},
		"bbb": {searchTool("listPullRequests", "review")},
	})
	if got := searchNames(t, manager, "pull requests"); len(got) != 2 {
		t.Fatal(got)
	}
	entries, err := manager.config.List(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	changed := entries[0].Server
	changed.Disabled = true
	if err := manager.config.Save(t.Context(), "aaa", changed); err != nil {
		t.Fatal(err)
	}
	want := []string{"bbb/listPullRequests"}
	if got := searchNames(t, manager, "pull requests"); !reflect.DeepEqual(got, want) {
		t.Fatalf("changed peer searchable: %v", got)
	}
}

func BenchmarkSearchCatalogs(b *testing.B) {
	tools := map[string]llm.ToolSpec{}
	for i := range 1024 {
		tools[fmt.Sprintf("getIssue%d", i)] = llm.ToolSpec{
			Description: "Find issue details " + strings.Repeat("catalog documentation ", 38),
			Parameters: json.RawMessage(
				`{"type":"object","properties":{"issueKey":{"type":"string"},"projectID":{"type":"string"}}}`,
			),
		}
	}
	for _, query := range []string{"issue details", ""} {
		b.Run(query, func(b *testing.B) {
			b.ReportAllocs()
			for b.Loop() {
				documents := []searchDocument{}
				for _, server := range []string{"aaa", "bbb", "ccc", "ddd"} {
					documents = append(documents, searchDocuments(server, tools, query == "")...)
				}
				if got := searchMatches(documents, query); len(got) == 0 {
					b.Fatal("no matches")
				}
			}
		})
	}
}
