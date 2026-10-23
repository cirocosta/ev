package tool

import (
	"context"
	"encoding/json"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/typesafe"
)

func TestVerifyClaimPreservesSourceIDsAndDisagreement(t *testing.T) {
	set := (&Set{}).Deciding(
		func(_ context.Context, r typesafe.Request) (typesafe.Response, error) {
			if len(r.Questions) != 3 {
				t.Fatalf("questions=%+v", r.Questions)
			}
			if r.Questions[0].ID != "verdict" ||
				!strings.Contains(r.Questions[1].Instructions, "only source e0") {
				t.Fatal("wrong scope")
			}
			if strings.Contains(r.State, "caller-id") {
				t.Fatal("caller IDs leaked into model context")
			}
			if !strings.Contains(r.State, "source one") ||
				!strings.Contains(r.State, "source two") {
				t.Fatal("missing evidence")
			}
			p := 1.0
			answer := func(choice string) typesafe.Answer {
				return typesafe.Answer{
					Type:          "choice",
					Choice:        choice,
					Confidence:    &p,
					Probabilities: map[string]*float64{choice: &p},
				}
			}
			return typesafe.Response{Model: typesafe.Model, Answers: map[string]typesafe.Answer{
				"verdict": answer("mixed"), "e0": answer("supported"), "e1": answer("contradicted"),
			}}, nil
		},
	)
	args := `{"claim":"The feature is enabled.","sources":[{"id":"caller-id: B","text":"source one"},{"id":"caller-id: A","text":"source two"}]}`
	result := set.Run(t.Context(), llm.ToolCall{Name: "verify_claim", Arguments: []byte(args)})
	if result.Failed {
		t.Fatal(result.Text)
	}
	var got evidenceResult
	if err := json.Unmarshal([]byte(result.Text), &got); err != nil {
		t.Fatal(err)
	}
	if got.Verdict.Choice != "mixed" || len(got.Sources) != 2 ||
		got.Sources[0].ID != "caller-id: B" ||
		got.Sources[0].Choice != "supported" ||
		got.Sources[1].ID != "caller-id: A" ||
		got.Sources[1].Choice != "contradicted" {
		t.Fatalf("lost disagreement or attribution: %+v", got)
	}
}

func TestRankEvidenceKeepsTiesAndZeroScores(t *testing.T) {
	set := (&Set{}).Deciding(
		func(_ context.Context, r typesafe.Request) (typesafe.Response, error) {
			scores := []float64{0, 1.5, 2, 1.5}
			answers := make(map[string]typesafe.Answer)
			for i, q := range r.Questions {
				if q.Type != "score" || len(q.Levels) != 3 ||
					!strings.Contains(q.Instructions, "source "+evidenceID(i)) ||
					!strings.Contains(q.Instructions, "Judge this source alone") {
					t.Fatalf("question=%+v", q)
				}
				p := 0.5
				answers[q.ID] = typesafe.Answer{
					Type:          "score",
					Score:         &scores[i],
					Confidence:    &p,
					Probabilities: map[string]*float64{"1": &p, "2": &p},
				}
			}
			return typesafe.Response{Model: typesafe.Model, Answers: answers}, nil
		},
	)
	args := `{"query":"Which change fixes the failure?","passages":[{"id":"zero","text":"a"},{"id":"tie-first","text":"b"},{"id":"best","text":"c"},{"id":"tie-last","text":"d"}]}`
	result := set.Run(t.Context(), llm.ToolCall{Name: "rank_evidence", Arguments: []byte(args)})
	if result.Failed {
		t.Fatal(result.Text)
	}
	var got evidenceResult
	if err := json.Unmarshal([]byte(result.Text), &got); err != nil {
		t.Fatal(err)
	}
	var ids []string
	for _, r := range got.Ranking {
		ids = append(ids, r.ID)
		if r.Confidence == nil || len(r.Probabilities) == 0 {
			t.Fatal("lost uncertainty")
		}
	}
	if !reflect.DeepEqual(ids, []string{"best", "tie-first", "tie-last", "zero"}) {
		t.Fatalf("ranking=%v", ids)
	}
}

func TestEvidenceToolsRejectInvalidInputBeforeCallback(t *testing.T) {
	set := (&Set{}).Deciding(func(context.Context, typesafe.Request) (typesafe.Response, error) {
		t.Fatal("invalid input reached callback")
		return typesafe.Response{}, nil
	})
	for _, name := range []string{"verify_claim", "rank_evidence"} {
		field, collection := "claim", "sources"
		if name == "rank_evidence" {
			field, collection = "query", "passages"
		}
		for _, value := range []any{nil, []evidencePassage{}, []evidencePassage{{ID: "same", Text: "a"}, {ID: "same", Text: "b"}}, []evidencePassage{{ID: "", Text: "a"}}, []evidencePassage{{ID: "a", Text: " "}}, []evidencePassage{{ID: "a", Text: strings.Repeat("x", 4097)}}} {
			data, _ := json.Marshal(map[string]any{field: "question", collection: value})
			if r := set.Run(t.Context(), llm.ToolCall{Name: name, Arguments: data}); !r.Failed {
				t.Fatalf("accepted %s", data)
			}
		}
		passages := make([]evidencePassage, 8)
		for i := range passages {
			passages[i] = evidencePassage{ID: evidenceID(i), Text: strings.Repeat("<", 4096)}
		}
		data, _ := json.Marshal(map[string]any{field: "question", collection: passages})
		if r := set.Run(t.Context(), llm.ToolCall{Name: name, Arguments: data}); !r.Failed {
			t.Fatal("accepted oversized input")
		}
	}
	// below the raw tool limit, but escaping expands the internal state past 32 KiB.
	args := `{"query":"q","passages":[{"id":"a","text":"` + strings.Repeat(
		"<",
		4096,
	) + `"},{"id":"b","text":"` + strings.Repeat(
		"<",
		4096,
	) + `"}]}`
	if r := set.Run(
		t.Context(),
		llm.ToolCall{Name: "rank_evidence", Arguments: []byte(args)},
	); !r.Failed ||
		!strings.Contains(r.Text, "encoded evidence") {
		t.Fatalf("result=%+v", r)
	}
}

func TestDecisionToolSchemasAreValid(t *testing.T) {
	set := (&Set{}).Deciding(
		func(context.Context, typesafe.Request) (typesafe.Response, error) { return typesafe.Response{}, nil },
	)
	for _, s := range set.Specs() {
		if !json.Valid(s.Parameters) {
			t.Fatalf("%s has invalid schema", s.Name)
		}
		if s.Name == "decide" {
			continue
		}
		var schema struct {
			Properties map[string]struct {
				MaxItems int `json:"maxItems"`
			} `json:"properties"`
		}
		if err := json.Unmarshal(s.Parameters, &schema); err != nil {
			t.Fatal(err)
		}
		field, limit := "sources", 7
		if s.Name == "rank_evidence" {
			field, limit = "passages", 8
		}
		if schema.Properties[field].MaxItems != limit {
			t.Errorf("%s limit=%d", s.Name, schema.Properties[field].MaxItems)
		}
	}
}
