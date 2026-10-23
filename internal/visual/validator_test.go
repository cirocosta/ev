package visual

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestPlainTextSkipsMissingHelper(t *testing.T) {
	blocks, err := (Client{Executable: "/missing/ev-validate"}).Validate(
		context.Background(),
		"ordinary prose",
	)
	if err != nil || len(blocks) != 0 {
		t.Fatalf("%v %v", blocks, err)
	}
}

func TestInvalidProtocolUnavailable(t *testing.T) {
	for _, data := range []string{`{"version":2,"blocks":[]}`, `not json`, `{"version":1,"blocks":[{"index":0,"language":"svg"}]}`} {
		if _, err := decode([]byte(data)); err == nil {
			t.Fatalf("accepted %s", data)
		}
	}
}

func TestMissingHelperUnavailable(t *testing.T) {
	_, err := (Client{Executable: "/missing/ev-validate"}).Validate(
		context.Background(),
		"```svg\n<svg/>\n```",
	)
	if err == nil {
		t.Fatal("missing helper accepted")
	}
}

func TestStrictEnvelope(t *testing.T) {
	for _, data := range []string{`{"version":1}`, `{"version":1,"blocks":null}`, `{"version":1,"blocks":[{"index":1,"language":"svg","source":"x","error":"` + strings.Repeat("x", 4097) + `"}]}`} {
		if _, err := decode([]byte(data)); err == nil {
			t.Fatal("accepted malformed envelope")
		}
	}
}

func TestHelperFailures(t *testing.T) {
	for _, tc := range []struct{ name, script, want string }{
		{"stderr", "echo 'invalid protocol input' >&2; exit 2", "invalid protocol input"},
		{"canceled", "exec sleep 20", "context deadline exceeded"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "ev-validate")
			if err := os.WriteFile(path, []byte("#!/bin/sh\n"+tc.script+"\n"), 0o700); err != nil {
				t.Fatal(err)
			}
			timeout := 2 * time.Second
			if tc.name == "canceled" {
				timeout = 100 * time.Millisecond
			}
			ctx, cancel := context.WithTimeout(t.Context(), timeout)
			defer cancel()
			_, err := (Client{Executable: path}).Validate(ctx, "```svg\n<svg/>\n```")
			if err == nil || !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("error %v", err)
			}
		})
	}
	_, err := (Client{Executable: filepath.Join(t.TempDir(), "missing")}).Validate(
		t.Context(),
		"```svg\nx\n```",
	)
	if err == nil || !strings.Contains(err.Error(), "make validate-install") {
		t.Fatalf("error %v", err)
	}
}

func TestResponseBounds(t *testing.T) {
	for _, n := range []int{64, 65} {
		blocks := make([]Block, n)
		for i := range blocks {
			blocks[i] = Block{Index: i + 1, Language: "svg"}
		}
		data, err := json.Marshal(struct {
			Version int     `json:"version"`
			Blocks  []Block `json:"blocks"`
		}{1, blocks})
		if err != nil {
			t.Fatal(err)
		}
		_, err = decode(data)
		if (err != nil) != (n > 64) {
			t.Fatalf("count %d: %v", n, err)
		}
	}
	if validBlock(Block{Index: 1, Language: "svg", Source: strings.Repeat("x", Limit+1)}, 1) {
		t.Fatal("oversized source accepted")
	}
}

func TestUnicodeDiagnosticWithInstalledHelper(t *testing.T) {
	helper := os.Getenv("EV_VISUAL_TEST_HELPER")
	if helper == "" {
		t.Skip("set EV_VISUAL_TEST_HELPER to the scratch-installed ev-validate binary")
	}
	markdown := "```svg\n<svg xmlns='http://www.w3.org/2000/svg'><" + strings.Repeat(
		"界",
		2000,
	) + "/></svg>\n```"
	blocks, err := (Client{Executable: helper}).Validate(t.Context(), markdown)
	if err != nil || len(blocks) != 1 || blocks[0].Error == "" {
		t.Fatalf("Unicode content error became unavailable: blocks=%+v err=%v", blocks, err)
	}
}
