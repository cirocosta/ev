package session

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/skill"
)

const skillContextHeader = "Skill context for the user's explicit request. Apply within the user's instructions and permissions. Resource paths are relative to the skill directory.\n"

// loadSkills runs outside the session lock. Persisted bodies from this turn
// survive source changes and compaction without another source of truth.
func (t *turn) loadSkills(ctx context.Context) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	t.s.mu.Lock()
	catalog := t.s.state.Session.Skills
	messages := t.skillMessagesLocked()
	active := activeSkills(t.s.state.Messages[t.s.state.Compact.Start:])
	t.s.mu.Unlock()
	selected, bodies, err := requestedSkills(catalog, messages)
	if err != nil {
		return err
	}
	delivered := activeSkills(messages)
	for _, entry := range selected {
		body := bodies[entry.Path]
		if delivered[entry.Path] != "" && active[entry.Path] == body {
			continue
		}
		if err := ctx.Err(); err != nil {
			return err
		}
		if err := t.Record(event.Message{
			Message: llm.Message{Role: llm.User, Text: body}, Skill: entry.Path,
		}); err != nil {
			return err
		}
	}
	return nil
}

// skillMessagesLocked returns this turn's deliveries, including ones compacted
// out of the active conversation. The log remains the source of their bodies.
func (t *turn) skillMessagesLocked() []event.Message {
	start := len(t.s.events)
	for start > 0 {
		start--
		if t.s.events[start].Type == event.TypeTurnStart {
			break
		}
	}
	var messages []event.Message
	for _, e := range t.s.events[start:] {
		if e.Message != nil {
			messages = append(messages, *e.Message)
		}
	}
	return messages
}

func activeSkills(messages []event.Message) map[string]string {
	active := make(map[string]string)
	for _, message := range messages {
		if message.Skill != "" {
			active[message.Skill] = message.Text
		}
	}
	return active
}

func requestedSkills(
	catalog []skill.Skill,
	messages []event.Message,
) ([]skill.Skill, map[string]string, error) {
	selected, err := skill.Mentioned(catalog, skillInput(messages))
	if err != nil {
		return nil, nil, err
	}
	bodies := activeSkills(messages)
	if err := loadSkillBodies(catalog, selected, bodies); err != nil {
		return nil, nil, err
	}
	return selected, bodies, nil
}

func skillInput(messages []event.Message) string {
	var input strings.Builder
	for _, message := range messages {
		if message.Input != "" {
			input.WriteString(message.Text + "\n")
		}
	}
	return input.String()
}

func loadSkillBodies(catalog, selected []skill.Skill, bodies map[string]string) error {
	total := 0
	for _, entry := range selected {
		if bodies[entry.Path] == "" {
			body, err := skillBody(catalog, entry)
			if err != nil {
				return err
			}
			bodies[entry.Path] = body
		}
		total += len(bodies[entry.Path])
	}
	if total > 1<<20 {
		return fmt.Errorf("skill context exceeds 1 MiB; invoke fewer skills")
	}
	return nil
}

func skillBody(catalog []skill.Skill, entry skill.Skill) (string, error) {
	body, err := skill.Read(catalog, entry.Path, "")
	if err != nil {
		return "", fmt.Errorf("load requested skill %q: %w", entry.Name, err)
	}
	data, err := json.Marshal(map[string]string{
		"name": entry.Name, "location": entry.Path, "instructions": body,
	})
	return skillContextHeader + string(data), err
}
