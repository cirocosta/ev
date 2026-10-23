// Package visual validates diagrams using the trusted sibling helper.
package visual

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

// Limit bounds protocol input and output bytes.
const Limit = 2 << 20

var fence = regexp.MustCompile("(?im)(`{3,}|~{3,})[ \\t]*(mermaid|svg)([ \\t\\r\\n]|$)")

// Block is a visual fence reported by the helper.
type Block struct {
	Index    int    `json:"index"`
	Language string `json:"language"`
	Source   string `json:"source"`
	Error    string `json:"error"`
}

// Language reports the first plausible visual fence, not validated extraction.
func Language(markdown string) string {
	match := fence.FindStringSubmatch(markdown)
	if len(match) == 0 {
		return "svg"
	}
	return strings.ToLower(match[2])
}

// Validator checks completed Markdown without viewer state.
type Validator interface {
	Validate(context.Context, string) ([]Block, error)
}

// Client resolves ev-validate beside ev when Executable is empty, never through PATH.
type Client struct{ Executable string }

// Validate returns helper failures as errors, never content diagnostics.
func (c Client) Validate(ctx context.Context, markdown string) ([]Block, error) {
	if !fence.MatchString(markdown) {
		return nil, nil
	}
	if len(markdown) > Limit {
		return nil, errors.New("diagram validation input exceeds limit")
	}
	path, err := c.path()
	if err != nil {
		return nil, err
	}
	data, err := json.Marshal(struct {
		Version  int    `json:"version"`
		Markdown string `json:"markdown"`
	}{1, markdown})
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, path)
	cmd.Stdin = bytes.NewReader(data)
	var output bounded
	cmd.Stdout = &output
	var stderr bounded
	cmd.Stderr = &stderr
	if err = cmd.Run(); err != nil {
		return nil, helperError(ctx, err, stderr.String())
	}
	return decode(output.Bytes())
}

func (c Client) path() (string, error) {
	if c.Executable != "" {
		return c.Executable, nil
	}
	path, err := os.Executable()
	if err != nil {
		return "", err
	}
	path, err = filepath.EvalSymlinks(path)
	if err != nil {
		return "", err
	}
	return filepath.Join(filepath.Dir(path), "ev-validate"), nil
}

type bounded struct{ bytes.Buffer }

func (b *bounded) Write(p []byte) (int, error) {
	if b.Len()+len(p) > Limit {
		return 0, errors.New("diagram validation output exceeds limit")
	}
	return b.Buffer.Write(p)
}

func helperError(ctx context.Context, err error, stderr string) error {
	if ctx.Err() != nil {
		return ctx.Err()
	}
	if errors.Is(err, os.ErrNotExist) {
		return errors.New("diagram validator missing; run make validate-install")
	}
	detail := strings.TrimSpace(stderr)
	if len(detail) > 4096 {
		detail = detail[:4096]
	}
	if detail != "" {
		return fmt.Errorf("diagram validator failed: %s", detail)
	}
	return fmt.Errorf("diagram validator could not complete its protocol: %w", err)
}

func decode(data []byte) ([]Block, error) {
	var response struct {
		Version int     `json:"version"`
		Blocks  []Block `json:"blocks"`
	}
	if err := json.Unmarshal(data, &response); err != nil {
		return nil, err
	}
	if response.Blocks == nil || len(response.Blocks) > 64 {
		return nil, errors.New("invalid diagram validator blocks")
	}
	if response.Version != 1 {
		return nil, errors.New("incompatible diagram validator")
	}
	for i, b := range response.Blocks {
		if !validBlock(b, i+1) {
			return nil, errors.New("invalid diagram validator response")
		}
	}
	return response.Blocks, nil
}

func validBlock(b Block, index int) bool {
	return b.Index == index && (b.Language == "svg" || b.Language == "mermaid") &&
		len(b.Source) <= Limit &&
		len(b.Error) <= 4096
}
