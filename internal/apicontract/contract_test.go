package apicontract

import (
	"bytes"
	"encoding/json"
	"go/ast"
	"go/parser"
	"go/token"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func rootDir(t testing.TB) string {
	t.Helper()
	_, file, _, ok := runtime.Caller(0)
	if !ok {
		t.Fatal("locate contract tests")
	}
	return filepath.Dir(filepath.Dir(filepath.Dir(file)))
}

func TestRegisteredRoutesHaveContracts(t *testing.T) {
	files, err := filepath.Glob(filepath.Join(rootDir(t), "internal", "server", "*.go"))
	if err != nil {
		t.Fatal(err)
	}
	routes := map[string]bool{}
	for _, path := range files {
		if strings.HasSuffix(path, "_test.go") {
			continue
		}
		file, err := parser.ParseFile(token.NewFileSet(), path, nil, 0)
		if err != nil {
			t.Fatal(err)
		}
		ast.Inspect(file, func(node ast.Node) bool {
			call, ok := node.(*ast.CallExpr)
			if !ok || len(call.Args) == 0 {
				return true
			}
			selector, ok := call.Fun.(*ast.SelectorExpr)
			if !ok || selector.Sel.Name != "HandleFunc" {
				return true
			}
			literal, ok := call.Args[0].(*ast.BasicLit)
			if !ok {
				t.Fatal("route registration must expose its method/path to the contract check")
			}
			pattern, err := strconv.Unquote(literal.Value)
			if err != nil {
				t.Fatal(err)
			}
			routes[pattern] = true
			return true
		})
	}
	covered := map[string]bool{}
	for _, o := range operations() {
		covered[o.method+" "+o.path] = true
	}
	if len(routes) < 81 {
		t.Fatalf("baseline has 81 operations, inspected only %d", len(routes))
	}
	if !reflect.DeepEqual(routes, covered) {
		t.Fatalf(
			"route contract drift: registered-only=%v contract-only=%v",
			difference(routes, covered),
			difference(covered, routes),
		)
	}
}

func difference(a, b map[string]bool) []string {
	out := []string{}
	for value := range a {
		if !b[value] {
			out = append(out, value)
		}
	}
	slices.Sort(out)
	return out
}

func TestGeneratedContractIsCurrent(t *testing.T) {
	data, err := Document()
	if err != nil {
		t.Fatal(err)
	}
	again, err := Document()
	if err != nil || !bytes.Equal(data, again) {
		t.Fatalf("generation is not deterministic: %v", err)
	}
	want, err := os.ReadFile(filepath.Join(rootDir(t), "api", "openapi.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(data, want) {
		t.Fatal("contract drift; run go run ./cmd/ev-api")
	}
	fixtures, err := Fixtures()
	if err != nil {
		t.Fatal(err)
	}
	want, err = os.ReadFile(filepath.Join(rootDir(t), "api", "testdata", "fixtures.json"))
	if err != nil || !bytes.Equal(fixtures, want) {
		t.Fatalf("wire fixture drift; run go run ./cmd/ev-api: %v", err)
	}
}

func TestWireFieldsPreserveEncoding(t *testing.T) {
	s := newSchemas()
	for _, o := range operations() {
		if _, err := o.document(s); err != nil {
			t.Fatal(err)
		}
	}
	message := s.definitions["event.Message"]
	properties := message["properties"].(map[string]any)
	for _, name := range []string{"role", "text", "replay", "tool_calls", "input"} {
		if properties[name] == nil {
			t.Errorf("flattened event message omits %s", name)
		}
	}
	if properties["Message"] != nil {
		t.Error("anonymous message must be flattened")
	}
	for name, value := range s.definitions {
		properties := value["properties"].(map[string]any)
		for _, forbidden := range []string{"SourceSeq", "ResolveSettings", "source_seq", "resolve_settings"} {
			if properties[forbidden] != nil {
				t.Errorf("%s exposes private %s", name, forbidden)
			}
		}
	}
}

func TestRequestConstraintsDoNotComeFromResponseTags(t *testing.T) {
	var create operation
	for _, o := range operations() {
		if o.id == "create" {
			create = o
		}
	}
	if !slices.Equal(create.required, []string{"id"}) {
		t.Fatalf("create required fields = %v; omitted defaults must be accepted", create.required)
	}
	s := newSchemas()
	if _, err := create.requestDocument(s); err != nil {
		t.Fatal(err)
	}
	if _, exists := s.definitions["api.CreateRequest.Request"]["required"]; exists {
		t.Fatal("input required fields were inferred from serialization tags")
	}
}

func TestHandlerAcceptsOmittedDefaultsAndRejectsMissingID(t *testing.T) {
	dir := t.TempDir()
	manager, err := session.NewManager(session.Deps{
		Dir: filepath.Join(dir, "sessions"), UserHome: dir, ConfigDir: filepath.Join(dir, "config"),
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	h := server.Handler(server.Config{
		Sessions: manager, Dir: dir,
		Defaults: event.Settings{Model: "example", Permissions: event.FullAccess},
	}, true, "")
	for _, c := range []struct {
		body   string
		status int
	}{
		{`{"id":"0123456789abcdef0123456789abcdef"}`, http.StatusOK},
		{`{"id":"0123456789abcdef0123456789abcdef","provider":null,"effort":null,"general":null}`, http.StatusOK},
		{`{}`, http.StatusBadRequest},
	} {
		r := httptest.NewRequest(http.MethodPost, "/v1/sessions", strings.NewReader(c.body))
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		if w.Code != c.status {
			t.Fatalf("%s: status %d, want %d; %s", c.body, w.Code, c.status, w.Body.String())
		}
		if c.status == http.StatusBadRequest {
			var body server.ErrorBody
			if err := json.Unmarshal(
				w.Body.Bytes(),
				&body,
			); err != nil ||
				body.Code != server.CodeInvalid {
				t.Fatalf("missing id error = %+v, %v", body, err)
			}
		}
	}
}

func TestNetworkOriginIsRefusedBeforeOperation(t *testing.T) {
	h := server.Handler(server.Config{}, false, "example")
	r := httptest.NewRequest(http.MethodGet, "/v1/info", nil)
	r.Header.Set("Origin", "https://example.invalid")
	r.Header.Set("Authorization", "Bearer example")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	var body server.ErrorBody
	if err := json.Unmarshal(w.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if w.Code != http.StatusForbidden || body.Code != server.CodeForbidden ||
		body.Error != "browser requests are refused" {
		t.Fatalf("origin refusal: %d %+v", w.Code, body)
	}
}

func TestBinaryAndNotModifiedResponses(t *testing.T) {
	s := newSchemas()
	for _, o := range operations() {
		responses, err := o.responses(s)
		if err != nil {
			t.Fatal(err)
		}
		if o.cache {
			notModified := responses["304"].(map[string]any)
			if _, ok := notModified["content"]; ok {
				t.Error("304 must have no body")
			}
		}
		if imageOperations[operationName(o.id)] {
			response := responses["200"].(map[string]any)
			if response["content"].(map[string]any)["image/*"] == nil {
				t.Errorf("%s lacks binary response", o.id)
			}
		}
	}
}

func TestFileParametersRequireAPath(t *testing.T) {
	for _, o := range operations() {
		for _, p := range o.parameters {
			if p.name != "path" {
				continue
			}
			if p.required != filePathOperations[operationName(o.id)] {
				t.Errorf("%s path required=%v", o.id, p.required)
			}
		}
	}
}

func TestPrivateSSHMirrorsMatchSource(t *testing.T) {
	for _, c := range []struct {
		path   string
		typeOf reflect.Type
	}{
		{"ssh_onboarding.go", reflect.TypeFor[sshRequest]()},
		{"ssh_onboarding.go", reflect.TypeFor[sshOperation]()},
		{"ssh_scan.go", reflect.TypeFor[sshAliasEntry]()},
		{"ssh_scan.go", reflect.TypeFor[sshAliases]()},
	} {
		path := filepath.Join(rootDir(t), "internal", "server", c.path)
		file, err := parser.ParseFile(token.NewFileSet(), path, nil, 0)
		if err != nil {
			t.Fatal(err)
		}
		var source *ast.StructType
		ast.Inspect(file, func(node ast.Node) bool {
			decl, ok := node.(*ast.TypeSpec)
			if ok && decl.Name.Name == c.typeOf.Name() {
				source, _ = decl.Type.(*ast.StructType)
			}
			return true
		})
		if source == nil || len(source.Fields.List) != c.typeOf.NumField() {
			t.Fatalf("%s wire fields changed", c.typeOf.Name())
		}
		for i, field := range source.Fields.List {
			actual := c.typeOf.Field(i)
			tag, err := strconv.Unquote(field.Tag.Value)
			if err != nil {
				t.Fatal(err)
			}
			if len(field.Names) != 1 || field.Names[0].Name != actual.Name ||
				tag != string(actual.Tag) {
				t.Errorf("%s field %d changed; update contract mirror", c.typeOf.Name(), i)
			}
		}
	}
}

func TestSDKReadmeExampleBuildsWithoutServer(t *testing.T) {
	data, err := os.ReadFile(filepath.Join(rootDir(t), "sdk", "go", "README.md"))
	if err != nil {
		t.Fatal(err)
	}
	_, code, ok := strings.Cut(string(data), "```go\n")
	if !ok {
		t.Fatal("SDK README has no complete Go example")
	}
	code, _, ok = strings.Cut(code, "\n```")
	if !ok {
		t.Fatal("SDK README Go example fence is incomplete")
	}
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "main.go"), []byte(code), 0o600); err != nil {
		t.Fatal(err)
	}
	module := "module example.com/ev-client\n\ngo 1.27.1\n\nrequire github.com/cirocosta/ev/sdk/go v0.0.0\n\nreplace github.com/cirocosta/ev/sdk/go => " + strconv.Quote(
		filepath.Join(rootDir(t), "sdk", "go"),
	) + "\n"
	if err := os.WriteFile(filepath.Join(dir, "go.mod"), []byte(module), 0o600); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("go", "build", "-o", filepath.Join(dir, "example"), ".")
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GOWORK=off")
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("external SDK example: %v\n%s", err, output)
	}
	cmd = exec.Command("go", "list", "-deps", "-f", "{{if .Module}}{{.Module.Path}}{{end}}", ".")
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GOWORK=off")
	output, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("external SDK dependencies: %v\n%s", err, output)
	}
	for _, name := range strings.Fields(string(output)) {
		if name != "example.com/ev-client" && name != "github.com/cirocosta/ev/sdk/go" {
			t.Errorf("SDK example pulls implementation module %s", name)
		}
	}
}
