package bugreport

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func fakeGitHub(t *testing.T, response string) (GitHub, string) {
	t.Helper()
	dir := t.TempDir()
	output := filepath.Join(dir, "response.json")
	request := filepath.Join(dir, "request.json")
	if err := os.WriteFile(output, []byte(response), 0o600); err != nil {
		t.Fatal(err)
	}
	script := filepath.Join(dir, "gh")
	body := `#!/bin/sh
if [ "$1" != api ] || [ "$2" != --hostname ] || [ "$3" != github.com ]; then exit 9; fi
case " $* " in
 *" repos/cirocosta/ev/issues "*|*" search/issues "*) ;;
 *) exit 10;;
esac
case " $* " in
 *" --method POST "*) cat > "$BUG_TEST_REQUEST";;
esac
cat "$BUG_TEST_RESPONSE"
`
	if err := os.WriteFile(script, []byte(body), 0o700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("BUG_TEST_RESPONSE", output)
	t.Setenv("BUG_TEST_REQUEST", request)
	t.Setenv("GH_HOST", "unrelated.example")
	return GitHub{Command: script}, request
}

func TestGitHubRejectsMalformedAbsenceAndUsesFixedHost(t *testing.T) {
	for _, response := range []string{"null", "{}", `{"message":"error"}`, `[null]`} {
		t.Run("find "+response, func(t *testing.T) {
			g, _ := fakeGitHub(t, response)
			if _, err := g.Find(t.Context(), "11111111111111111111111111111111"); err == nil {
				t.Fatalf("accepted malformed listing %s", response)
			}
		})
	}
	for _, response := range []string{"null", "{}", `{"items":null,"incomplete_results":false}`, `{"items":[],"incomplete_results":true}`, `{"items":[]}`} {
		t.Run("candidates "+response, func(t *testing.T) {
			g, _ := fakeGitHub(t, response)
			if _, err := g.Candidates(t.Context(), "ev error"); err == nil {
				t.Fatalf("accepted malformed search %s", response)
			}
		})
	}
	g, _ := fakeGitHub(t, `{"items":[],"incomplete_results":false}`)
	if candidates, err := g.Candidates(
		t.Context(),
		"ev error",
	); err != nil ||
		len(candidates) != 0 {
		t.Fatalf("candidates=%v err=%v", candidates, err)
	}
}

func TestGitHubFindsMarkersAndCreatesOneStructuredIssue(t *testing.T) {
	id := "11111111111111111111111111111111"
	g, _ := fakeGitHub(
		t,
		`[{"html_url":"https://github.com/cirocosta/ev/issues/42","body":"<!-- ev-report:`+id+` -->"}]`,
	)
	if url, err := g.Find(
		t.Context(),
		id,
	); err != nil ||
		url != "https://github.com/cirocosta/ev/issues/42" {
		t.Fatalf("url=%s err=%v", url, err)
	}
	g, request := fakeGitHub(t, `{"html_url":"https://github.com/cirocosta/ev/issues/43"}`)
	body := "Literal $(echo secret) and `backticks`\n\n<!-- ev-report:" + id + " -->"
	if url, err := g.Create(t.Context(), id, "tool: literal title", body); err != nil || url == "" {
		t.Fatalf("url=%s err=%v", url, err)
	}
	data, err := os.ReadFile(request)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(data), "$(echo secret)") ||
		!strings.Contains(string(data), "`backticks`") {
		t.Fatal("request changed literal text")
	}
}

func TestGitHubNeverExposesCommandErrors(t *testing.T) {
	path := filepath.Join(t.TempDir(), "gh")
	if err := os.WriteFile(
		path,
		[]byte("#!/bin/sh\necho 'SECRET-TOKEN' >&2\nexit 1\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	_, err := (GitHub{Command: path}).Find(t.Context(), "11111111111111111111111111111111")
	if err == nil || strings.Contains(err.Error(), "SECRET") ||
		strings.Contains(err.Error(), "%!w") {
		t.Fatalf("error=%v", err)
	}
}
