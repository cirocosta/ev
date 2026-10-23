package typesafe

import (
	"encoding/json"
	"errors"
	"math"
	"strconv"
)

// Response preserves uncertainty and usage without interpreting it as permission.
type Response struct {
	Model   string            `json:"model"`
	Answers map[string]Answer `json:"answers"`
	Usage   *Usage            `json:"usage"`
}

// Usage counts TypeSafe tokens separately from the calling model's usage.
type Usage struct {
	Input  *int64 `json:"input_tokens"`
	Output *int64 `json:"output_tokens"`
}

// Answer holds the fields belonging to its question type. Pointers distinguish
// missing values from meaningful zero probabilities and scores.
type Answer struct {
	Type          string              `json:"type"`
	Choice        string              `json:"choice,omitempty"`
	Score         *float64            `json:"score,omitempty"`
	Noul          *float64            `json:"noul,omitempty"`
	Confidence    *float64            `json:"confidence,omitempty"`
	Probabilities map[string]*float64 `json:"probabilities,omitempty"`
}

func parseResponse(data []byte, questions []Question) (Response, error) {
	var r Response
	if err := json.Unmarshal(data, &r); err != nil {
		return Response{}, errors.New("jev sent a malformed answer")
	}
	if r.Model == "" || len(r.Model) > 128 || len(r.Answers) != len(questions) ||
		!validUsage(r.Usage) {
		return Response{}, errors.New("jev sent incomplete answer metadata")
	}
	for _, q := range questions {
		a := r.Answers[q.ID]
		if !a.valid(q) {
			return Response{}, errors.New(
				"jev sent an invalid answer; continue without this decision",
			)
		}
	}
	return r, nil
}

func validUsage(u *Usage) bool {
	return u != nil && u.Input != nil && u.Output != nil && *u.Input >= 0 && *u.Output >= 0
}

func (a Answer) valid(q Question) bool {
	if a.Type != q.Type {
		return false
	}
	switch q.Type {
	case "noul":
		return probability(a.Noul) && a.Choice == "" && a.Score == nil && a.Confidence == nil &&
			len(a.Probabilities) == 0
	case "choice":
		if a.Score != nil || a.Noul != nil || !probability(a.Confidence) {
			return false
		}
		return a.validChoice(q)
	case "score":
		if a.Choice != "" || a.Noul != nil || !probability(a.Confidence) {
			return false
		}
		return a.validScore(q)
	}
	return false
}

func (a Answer) validChoice(q Question) bool {
	labels := make([]string, len(q.Options))
	for i, o := range q.Options {
		labels[i] = o.ID
	}
	if !distribution(a.Probabilities, labels) {
		return false
	}
	selected := a.Probabilities[a.Choice]
	if selected == nil {
		return false
	}
	for _, p := range a.Probabilities {
		if *p > *selected {
			return false
		}
	}
	return true
}

func (a Answer) validScore(q Question) bool {
	labels := make([]string, len(q.Levels))
	for i := range labels {
		labels[i] = strconv.Itoa(i)
	}
	if !distribution(a.Probabilities, labels) || a.Score == nil {
		return false
	}
	expected := 0.0
	for i, label := range labels {
		expected += float64(i) * *a.Probabilities[label]
	}
	// allow rounding of each probability and the returned mean.
	return *a.Score >= 0 && *a.Score <= float64(len(labels)-1) &&
		math.Abs(*a.Score-expected) <= 0.02
}

func distribution(ps map[string]*float64, labels []string) bool {
	if len(ps) != len(labels) {
		return false
	}
	sum := 0.0
	for _, label := range labels {
		p := ps[label]
		if !probability(p) {
			return false
		}
		sum += *p
	}
	return math.Abs(sum-1) <= 0.001
}

func probability(p *float64) bool { return p != nil && !math.IsNaN(*p) && *p >= 0 && *p <= 1 }
