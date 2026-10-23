package session

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"reflect"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// Scripted replies test publication, not the model's semantic selectivity.
func TestCompanionQuietMilestonesStillPublishProgress(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	provider := &fake{}
	for index := range 6 {
		provider.steps = append(
			provider.steps,
			func(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
				var batch companionBatch
				if err := json.Unmarshal(
					[]byte(r.Messages[len(r.Messages)-1].Text),
					&batch,
				); err != nil {
					t.Fatal(err)
				}
				reply := map[string]any{
					"label": event.Label{
						Title:   "Annotation workflow",
						State:   event.LabelWorking,
						Summary: fmt.Sprintf("Progress %d", index),
					},
					"milestones": []any{},
				}
				if index == 0 || index == 4 {
					reply["milestones"] = []any{
						map[string]any{
							"seq":   batch.Through,
							"title": fmt.Sprintf("Outcome %d", index),
						},
					}
				}
				text, err := json.Marshal(reply)
				if err != nil {
					t.Fatal(err)
				}
				return llm.Response{
					Message: llm.Message{Role: llm.Assistant, Text: string(text)},
				}, nil
			},
		)
	}
	var previous *event.Label
	for index := range 6 {
		companionSource(t, s, fmt.Sprintf("source %d", index))
		label, err := h.manager.Observe(t.Context(), s.Info().ID, provider)
		if err != nil {
			t.Fatal(err)
		}
		want := 1
		if index >= 4 {
			want = 2
		}
		if len(label.Timeline) != want || label.Summary != fmt.Sprintf("Progress %d", index) {
			t.Fatalf("batch %d: %+v", index, label)
		}
		if previous != nil {
			if label.Through <= previous.Through ||
				!reflect.DeepEqual(label.Timeline[:len(previous.Timeline)], previous.Timeline) {
				t.Fatalf("quiet batch lost progress or changed accepted milestones: %+v", label)
			}
		}
		peek, err := h.manager.peek(s.Info().ID)
		if err != nil {
			t.Fatal(err)
		}
		// replay strips time.Time's monotonic clock; compare the persisted values.
		loadedJSON, _ := json.Marshal(label)
		peekJSON, _ := json.Marshal(peek.Label)
		if !bytes.Equal(loadedJSON, peekJSON) {
			t.Fatalf("unloaded projection differs: loaded=%s peek=%s", loadedJSON, peekJSON)
		}
		previous = label
	}
}
