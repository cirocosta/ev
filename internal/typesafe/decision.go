package typesafe

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"unicode/utf8"
)

// Request asks bounded questions about explicit evidence, never implicit history.
type Request struct {
	State     string     `json:"state"`
	Questions []Question `json:"questions"`
}

// Question describes one choice, ordered score, or yes/no probability.
type Question struct {
	ID           string   `json:"id"`
	Type         string   `json:"type"`
	Instructions string   `json:"instructions"`
	Options      []Option `json:"options,omitempty"`
	Levels       []string `json:"levels,omitempty"`
}

// Option gives a stable result label and the evidence that would favor it.
type Option struct {
	ID          string `json:"id"`
	Description string `json:"description"`
}

var identifier = regexp.MustCompile(`^[a-zA-Z][a-zA-Z0-9_-]{0,47}$`)

// Validate rejects invalid input before credentials or budget are accessed.
func (r Request) Validate() error {
	if strings.TrimSpace(r.State) == "" || len(r.State) > 32<<10 || !utf8.ValidString(r.State) {
		return errors.New("decide needs nonempty state text of at most 32768 UTF-8 bytes")
	}
	if len(r.Questions) < 1 || len(r.Questions) > 8 {
		return errors.New("decide needs 1 to 8 questions")
	}
	seen := make(map[string]bool)
	for _, q := range r.Questions {
		if !identifier.MatchString(q.ID) || seen[q.ID] {
			return errors.New(
				"question IDs must be unique, start with a letter, and contain at most 48 ASCII letters, digits, underscores or hyphens",
			)
		}
		seen[q.ID] = true
		if err := q.validate(); err != nil {
			return fmt.Errorf("question %s: %w", q.ID, err)
		}
	}
	return nil
}

func (q Question) validate() error {
	if err := decisionText(q.Instructions); err != nil {
		return fmt.Errorf("instructions: %w", err)
	}
	return q.validateCriteria()
}

func (q Question) validateCriteria() error {
	switch q.Type {
	case "choice":
		if len(q.Levels) != 0 || !between(len(q.Options), 2, 16) {
			return errors.New("choice needs 2 to 16 options and no levels")
		}
		return validateOptions(q.Options)
	case "score":
		if len(q.Options) != 0 || !between(len(q.Levels), 2, 10) {
			return errors.New("score needs 2 to 10 levels and no options")
		}
		return validateLevels(q.Levels)
	case "noul":
		if len(q.Options) != 0 || len(q.Levels) != 0 {
			return errors.New("noul accepts neither options nor levels")
		}
	default:
		return errors.New("type must be choice, score, or noul")
	}
	return nil
}

func validateLevels(levels []string) error {
	for _, level := range levels {
		if err := decisionText(level); err != nil {
			return fmt.Errorf("level: %w", err)
		}
	}
	return nil
}

func validateOptions(options []Option) error {
	seen := make(map[string]bool)
	for _, o := range options {
		if !identifier.MatchString(o.ID) || seen[o.ID] {
			return errors.New("option IDs must be unique and use the question ID format")
		}
		seen[o.ID] = true
		if err := decisionText(o.Description); err != nil {
			return fmt.Errorf("option description: %w", err)
		}
	}
	return nil
}

func decisionText(s string) error {
	if strings.TrimSpace(s) == "" || utf8.RuneCountInString(s) > 2000 || !utf8.ValidString(s) {
		return errors.New("supply nonempty text of at most 2000 Unicode code points")
	}
	return nil
}

func (r Request) questions() map[string]any {
	questions := make(map[string]any, len(r.Questions))
	for _, q := range r.Questions {
		item := map[string]any{"type": q.Type, "instructions": q.Instructions}
		switch q.Type {
		case "choice":
			options := make(map[string]string, len(q.Options))
			for _, o := range q.Options {
				options[o.ID] = o.Description
			}
			item["criteria"] = options
		case "score":
			item["criteria"] = q.Levels
		}
		questions[q.ID] = item
	}
	return questions
}

// Decide returns only validated typed fields from the response.
func (c Client) Decide(ctx context.Context, key string, r Request) (Response, error) {
	if err := r.Validate(); err != nil {
		return Response{}, err
	}
	data, err := c.Ask(ctx, key, r.State, r.questions())
	if err != nil {
		return Response{}, err
	}
	return parseResponse(data, r.Questions)
}

func between(n, low, high int) bool { return n >= low && n <= high }
