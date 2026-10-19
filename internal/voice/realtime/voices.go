package realtime

import (
	"fmt"
	"slices"
	"strings"
)

// subscriptionVoices follows Codex's builtin v1 catalog for the subscription
// AVAS transport. The public Realtime v2 catalog uses different voices.
var subscriptionVoices = [...]string{
	"arbor", "breeze", "cove", "ember", "juniper", "maple", "sol", "spruce", "vale",
}

// Voices returns the supported subscription voice names in canonical form.
func Voices() []string {
	return slices.Clone(subscriptionVoices[:])
}

// ResolveVoice trims whitespace and resolves case-insensitive subscription
// voice names, including the observed "cov" transcription as "cove".
// unknown names return an error with the available choices instead of a guess.
func ResolveVoice(name string) (string, error) {
	voice := strings.ToLower(strings.TrimSpace(name))
	if voice == "cov" {
		voice = "cove"
	}
	if slices.Contains(subscriptionVoices[:], voice) {
		return voice, nil
	}
	return "", fmt.Errorf(
		"unknown subscription voice %q; choose from: %s",
		name,
		strings.Join(subscriptionVoices[:], ", "),
	)
}
