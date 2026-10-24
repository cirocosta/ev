package tool

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
)

// CodeModeTool names the bounded orchestration tool.
const CodeModeTool = "codemode"

func codeModeTool() Tool {
	return Tool{
		Spec: spec(
			CodeModeTool,
			`Run a bounded Lisp expression to orchestrate native tools serially. Syntax: literals are JSON strings, numbers, true, false, null; variables are bare names. Forms: (let name value body...), (if condition then else), (do expr...), (map item array expr), (filter item array predicate), (and left right), (or left right), all conditions strictly boolean. Builtins: (list values...), (object "key" value ...), (get object key) or (get array index), (len value), binary + - * / = < >, (not value), (json string), (call "tool_name" argument_object). A call returns {text:string,failed:bool,data:JSON-or-null}; failed or denied calls stop execution immediately. Only the final expression is returned. read_file data has content (unnumbered text), path, start_line, end_line, total_lines, truncated; check truncated before assuming a complete file. shell data is the process observation with output/running/exit_code. MCP data is structuredContent when available. Example: (let r (call "read_file" (object "path" "rows.json")) (len (json (get (get r "data") "content")))). No functions, recursion, imports or mutation. Limits: 64 KiB source, depth 128, 1M steps, 100K values, 8 MiB bytes, 32 calls. Effects require normal approval and are not rolled back on failure; never blindly retry. Nested codemode is forbidden.`,
			`{"source":{"type":"string"}}`,
			"source",
		),
		Run: func(_ context.Context, _ json.RawMessage) (Result, error) {
			return Result{}, fmt.Errorf(
				"codemode requires the agent execution host; direct tool execution is unavailable",
			)
		},
	}
}

// DecodeCodeMode strictly validates the outer orchestration arguments.
func DecodeCodeMode(args json.RawMessage) (string, error) {
	var input struct {
		Source *string `json:"source"`
	}
	d := json.NewDecoder(bytes.NewReader(args))
	d.DisallowUnknownFields()
	if err := d.Decode(&input); err != nil {
		return "", fmt.Errorf("invalid arguments: %w", err)
	}
	if input.Source == nil {
		return "", fmt.Errorf("invalid arguments: source must be a string")
	}
	if err := d.Decode(new(any)); err != io.EOF {
		return "", fmt.Errorf("invalid arguments: expected one JSON object")
	}
	return *input.Source, nil
}
