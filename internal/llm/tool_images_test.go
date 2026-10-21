package llm

import (
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"testing"
)

func TestToolImagesProviderRequests(t *testing.T) {
	for _, provider := range []string{"chat", "codex", "nonvision"} {
		t.Run(provider, func(t *testing.T) {
			req := Request{
				Messages: []Message{
					{Role: User, Text: "inspect"},
					{
						Role: Assistant,
						ToolCalls: []ToolCall{
							{ID: "a", Name: "browser", Arguments: json.RawMessage(`{}`)},
							{ID: "b", Name: "browser", Arguments: json.RawMessage(`{}`)},
						},
					},
				},
			}
			for _, id := range []string{"a", "b"} {
				m := Message{Role: Tool, ToolCallID: id, Text: "result " + id}
				for i := 0; i < 5; i++ {
					m.Attachments = append(
						m.Attachments,
						Attachment{
							Ref:  fmt.Sprintf("%s%d", id, i),
							Name: fmt.Sprintf("%s%d.png", id, i),
							Mime: "image/png",
						},
					)
				}
				req.Messages = append(req.Messages, m)
			}
			req.Messages = append(req.Messages, Message{Role: Assistant, Text: "done"})
			reads := 0
			req.Blob = func(ref string) ([]byte, error) {
				reads++
				if ref == "b4" {
					return nil, errors.New("missing")
				}
				return []byte("pixels"), nil
			}
			var data []byte
			var err error
			if provider == "codex" {
				data, err = (&Codex{model: "test"}).body(req)
			} else {
				c := &Chat{model: "test"}
				if provider == "nonvision" {
					c.vision = new(false)
				}
				data, err = c.body(req)
			}
			if err != nil {
				t.Fatal(err)
			}
			var body struct {
				Messages []struct {
					Role       string
					Content    json.RawMessage
					ToolCallID string `json:"tool_call_id"`
				}
				Input []struct {
					Type    string
					Role    string
					Output  *string
					Content json.RawMessage
				}
			}
			if err = json.Unmarshal(data, &body); err != nil {
				t.Fatal(err)
			}
			if provider == "codex" {
				if len(body.Input) != 8 || body.Input[3].Type != "function_call_output" ||
					body.Input[4].Type != "function_call_output" ||
					*body.Input[3].Output != "result a" ||
					body.Input[5].Role != User ||
					body.Input[6].Role != User {
					t.Fatalf("input = %s", data)
				}
			} else {
				if len(body.Messages) != 7 || body.Messages[2].Role != Tool ||
					body.Messages[3].Role != Tool ||
					string(body.Messages[2].Content) != `"result a"` ||
					body.Messages[4].Role != User ||
					body.Messages[5].Role != User {
					t.Fatalf("messages = %s", data)
				}
			}
			text := string(data)
			for _, id := range []string{"a", "b"} {
				if !strings.Contains(text, "tool call "+id) {
					t.Fatalf("missing attribution: %s", data)
				}
			}
			if !strings.Contains(text, "untrusted") {
				t.Fatalf("missing trust boundary: %s", data)
			}
			if provider == "nonvision" {
				if reads != 0 || strings.Contains(text, "base64") ||
					!strings.Contains(text, "does not support image") {
					t.Fatalf("nonvision: %s reads=%d", data, reads)
				}
				return
			}
			if reads != 8 || strings.Count(text, "data:image/png;base64,cGl4ZWxz") != 7 ||
				!strings.Contains(text, "shown earlier") ||
				!strings.Contains(text, "missing") {
				t.Fatalf("images: %s reads=%d", data, reads)
			}
			if len(req.Messages[2].Attachments) != 5 {
				t.Fatal("mutated history")
			}
		})
	}
}

func TestProviderMessagesToolImageGroups(t *testing.T) {
	image := []Attachment{{Ref: "shot", Name: "shot.png", Mime: "image/png"}}
	messages := []Message{
		{Role: Tool, ToolCallID: "a", Attachments: image},
		{Role: Tool, ToolCallID: "b", Text: "no image"},
		{Role: Assistant, Text: "between"},
		{Role: Tool, ToolCallID: "c", Attachments: image},
	}
	var roles, ids []string
	for m := range providerMessages(messages) {
		roles = append(roles, m.Role)
		if m.Role == User {
			ids = append(ids, m.Text)
		}
	}
	if strings.Join(roles, ",") != "tool,tool,user,assistant,tool,user" || len(ids) != 2 ||
		!strings.Contains(ids[0], "call a") ||
		!strings.Contains(ids[1], "call c") {
		t.Fatalf("roles=%v images=%v", roles, ids)
	}
}

func TestProviderMessagesWithoutImagesDoesNotAllocate(t *testing.T) {
	messages := []Message{
		{Role: User, Text: "hello"},
		{Role: Assistant},
		{Role: Tool, Text: "result"},
		{Role: Assistant, Text: "done"},
	}
	count := 0
	allocs := testing.AllocsPerRun(100, func() {
		for range providerMessages(messages) {
			count++
		}
	})
	if allocs != 0 {
		t.Fatalf("projection allocates %g times", allocs)
	}
	if count == 0 {
		t.Fatal("no messages yielded")
	}
}

func TestProviderMessagesCanRepeatAndStopWithinToolGroup(t *testing.T) {
	messages := []Message{
		{Role: Tool, ToolCallID: "a", Attachments: []Attachment{{Ref: "shot"}}},
		{Role: Tool, ToolCallID: "b"},
		{Role: Assistant, Text: "done"},
	}
	sequence := providerMessages(messages)
	for stop := 1; stop <= 4; stop++ {
		count := 0
		for range sequence {
			count++
			if count == stop {
				break
			}
		}
		if count != stop {
			t.Fatalf("stop=%d yielded=%d", stop, count)
		}
	}
	if len(messages[0].Attachments) != 1 {
		t.Fatal("projection mutated tool attachment")
	}
}
