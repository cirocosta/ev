package llm

import (
	"encoding/json"
	"strings"
	"testing"
)

func codexOutput(t *testing.T, events string) Response {
	t.Helper()
	s := codexStream{model: "gpt-test", stream: quiet{}, items: make(map[int]responseItem)}
	if err := readSSE(strings.NewReader(events), s.consume); err != nil {
		t.Fatal(err)
	}
	return s.response()
}

func TestCodexReplaysCompletedOutputInOrder(t *testing.T) {
	output := `[
		{"type":"message","id":"msg1","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Checking.","annotations":[]}]},
		{"type":"reasoning","id":"r1","encrypted_content":"one","summary":[]},
		{"type":"function_call","id":"fc1","call_id":"c1","name":"read_file","arguments":"{\"path\":\"one\"}"},
		{"type":"reasoning","id":"r2","encrypted_content":"two","summary":[]},
		{"type":"function_call","id":"fc2","call_id":"c2","name":"read_file","arguments":"{\"path\":\"two\"}"}
	]`
	var compact strings.Builder
	for _, line := range strings.Split(output, "\n") {
		compact.WriteString(strings.TrimSpace(line))
	}
	response := codexOutput(
		t,
		sse(`{"type":"response.completed","response":{"output":`+compact.String()+`}}`),
	)
	if provider := response.Message.Replay.Provider; provider == "" || provider == "codex" {
		t.Fatal(
			"full output uses a legacy supplemental-replay identity; older readers would duplicate it",
		)
	}
	// replay must survive the event log's JSON boundary, as it does on a fork.
	data, err := json.Marshal(response.Message)
	if err != nil {
		t.Fatal(err)
	}
	var message Message
	if err := json.Unmarshal(data, &message); err != nil {
		t.Fatal(err)
	}
	body := (&Codex{model: "gpt-test"}).structuredBody(Request{Messages: []Message{message}})
	encoded, err := json.Marshal(body.Input)
	if err != nil {
		t.Fatal(err)
	}
	var input any
	if err := json.Unmarshal(encoded, &input); err != nil {
		t.Fatal(err)
	}
	assertJSON(t, input, output)
	if message.Text != "Checking." || len(message.ToolCalls) != 2 {
		t.Fatalf("visible message = %+v", message)
	}
	for _, mismatch := range []struct{ model, provider string }{
		{"different", "codex"}, {"gpt-test", "other-provider"},
	} {
		t.Run(mismatch.model+"/"+mismatch.provider, func(t *testing.T) {
			c := &Codex{model: mismatch.model}
			message.Replay.Provider = mismatch.provider
			body := c.structuredBody(Request{Messages: []Message{message}})
			if len(body.Input) != 3 {
				t.Fatalf("incompatible replay replaced generic text and calls: %+v", body.Input)
			}
		})
	}
}

func TestCodexReplayEstimateDoesNotCountOutputTwice(t *testing.T) {
	response := codexOutput(t, sse(`{"type":"response.completed","response":{"output":[`+
		`{"type":"reasoning","encrypted_content":"hidden","summary":[]},`+
		`{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"Done."}]}]}}`))
	if size := (&Codex{model: "gpt-test"}).ReplaySize(response.Message); size != 0 {
		t.Fatalf("generic text and replay both counted: %d bytes", size)
	}
}

func TestCodexEmptyToolOutputRetainsRequiredField(t *testing.T) {
	body, err := (&Codex{model: "test"}).body(Request{Messages: []Message{
		{Role: Tool, ToolCallID: "call"},
	}})
	if err != nil {
		t.Fatal(err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(body, &decoded); err != nil {
		t.Fatal(err)
	}
	assertJSON(
		t,
		decoded["input"],
		`[{"type":"function_call_output","call_id":"call","output":""}]`,
	)
}

func TestCodexTerminalOutputReplacesStreamedItems(t *testing.T) {
	response := codexOutput(t, sse(
		`{"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","call_id":"stale","name":"shell","arguments":"{}"}}`,
		`{"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done."}]}]}}`,
	))
	if response.Message.Text != "Done." || len(response.Message.ToolCalls) != 0 {
		t.Fatalf("terminal output retained stale work: %+v", response.Message)
	}
}

func TestCodexDoneItemsAreFallbackOnlyWhenOutputIsAbsent(t *testing.T) {
	for _, output := range []string{"", `,"output":[]`, `,"output":null`} {
		t.Run(output, func(t *testing.T) {
			response := codexOutput(t, sse(
				`{"type":"response.output_text.delta","output_index":0,"delta":"stale"}`,
				`{"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","phase":"partial_answer","content":[{"type":"output_text","text":"Part."}]}}`,
				`{"type":"response.completed","response":{"usage":{}`+output+`}}`,
			))
			if output == "" {
				if response.Message.Phase != "partial_answer" || response.Message.Replay == nil ||
					response.Message.Replay.Provider != codexOutputReplay {
					t.Fatalf("lost done output: %+v", response.Message)
				}
			} else if response.Message.Text != "" || response.Message.Replay != nil {
				t.Fatalf("retained output despite authoritative empty list: %+v", response.Message)
			}
		})
	}
}

func TestCodexEmptyCompletedMessageReplacesDeltas(t *testing.T) {
	for _, terminal := range []string{
		`{"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[]}]}}`,
		`{"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","content":[]}}` + "\n" +
			`{"type":"response.completed","response":{}}`,
	} {
		events := []string{`{"type":"response.output_text.delta","delta":"stale"}`}
		events = append(events, strings.Split(terminal, "\n")...)
		if response := codexOutput(t, sse(events...)); response.Message.Text != "" {
			t.Fatalf("empty completed message retained stale deltas: %+v", response.Message)
		}
	}
}

func TestCodexFinalTextIncludesItemsWithoutDeltas(t *testing.T) {
	response := codexOutput(t, sse(
		`{"type":"response.output_text.delta","output_index":0,"delta":"Checking."}`,
		`{"type":"response.completed","response":{"output":[`+
			`{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Checking."}]},`+
			`{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"Done."}]}]}}`,
	))
	if response.Message.Text != "Checking.Done." {
		t.Fatalf("final text = %q", response.Message.Text)
	}
}

// a call's arguments, often a whole file, are stored once: the replay keeps
// the item without them and the request puts them back.
func TestCodexReplayStoresCallArgumentsOnce(t *testing.T) {
	big := strings.Repeat("x", 4096)
	output := `[{"type":"function_call","id":"fc1","call_id":"c1","name":"write_file","arguments":"{\"path\":\"a\",\"content\":\"` + big + `\"}"}]`
	response := codexOutput(
		t,
		sse(`{"type":"response.completed","response":{"output":`+output+`}}`),
	)
	data, err := json.Marshal(response.Message)
	if err != nil {
		t.Fatal(err)
	}
	if n := strings.Count(string(data), big); n != 1 {
		t.Fatalf("arguments stored %d times in %d bytes", n, len(data))
	}
	var message Message
	if err := json.Unmarshal(data, &message); err != nil {
		t.Fatal(err)
	}
	body := (&Codex{model: "gpt-test"}).structuredBody(Request{Messages: []Message{message}})
	encoded, err := json.Marshal(body.Input)
	if err != nil {
		t.Fatal(err)
	}
	var input any
	if err := json.Unmarshal(encoded, &input); err != nil {
		t.Fatal(err)
	}
	assertJSON(t, input, output)
}

func TestAppendQuotedMatchesEncodingJSON(t *testing.T) {
	for _, text := range []string{"", `{"a":"b\"c"}`, "tab\tnew\nline\r\x01\x1f", "émoji ✓ <&>", `back\slash`} {
		want, err := json.Marshal(text)
		if err != nil {
			t.Fatal(err)
		}
		var decoded string
		got := appendQuoted(nil, []byte(text))
		if err := json.Unmarshal(got, &decoded); err != nil || decoded != text {
			t.Fatalf("%q: got %s want %s (%v)", text, got, want, err)
		}
	}
}
