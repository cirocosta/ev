package memory

import "testing"

func TestSecretRefusesCredentials(t *testing.T) {
	for _, text := range []string{
		"the deploy token is ghp_abcdefghijklmnopqrstuvwxyz0123456789",
		"use github_pat_11ABCDEFG0123456789_abcdefghijklmnop for the API",
		"OPENAI key sk-proj-abcdefghijklmnopqrstuvwxyz012345",
		"anthropic: sk-ant-api03-abcdefghijklmnopqrstuvwx",
		"AWS id AKIAIOSFODNN7EXAMPLE works",
		"-----BEGIN OPENSSH PRIVATE KEY----- b3BlbnNzaC1rZXktdjEAAAAA",
		"clone https://ciro:hunter22@github.com/a/b",
		"the db password=correcthorse in staging",
		`settings has "api_key": "q8Fj2Lm0Zx"`,
		"slack xoxb-1234567890-abcdefghij works",
		"jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N",
		"export DB_PASSWORD=hunter2 before running",
		"GITHUB_TOKEN=abc123def456 in the CI env",
		"curl -H 'Authorization: Bearer abcdefghijklmnop1234'",
		"stripe sk_live_abcdefghijklmnop1234",
		"random Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MEFCQ0RFRkdISUpLTE1O",
	} {
		if _, ok := Secret(text); !ok {
			t.Errorf("Secret(%q) = false, want a refusal", text)
		}
	}
}

func TestSecretAcceptsOrdinaryFacts(t *testing.T) {
	for _, text := range []string{
		"Run make fmt check test before committing.",
		"Commit 3650cc8b1f2e4d5c6a7b8c9d0e1f2a3b4c5d6e7f fixed the flaky test.",
		"Session ids look like 550e8400-e29b-41d4-a716-446655440000.",
		"go.sum hash h1:2c7e8f1a9b3d4e5f60718293a4b5c6d7e8f90123 is fine",
		"The token is read from $EV_TOKEN; set token=$EV_TOKEN in CI.",
		"password=<from 1Password> lives in the vault; never inline it.",
		"Tokens live in ~/.ev/token; read it with cat, never echo it.",
		"AuthenticationControllerFactory is the entry point.",
		"The token: refreshed daily by the login flow.",
		"auth=required for every endpoint but info.",
		"The column pk_users_notification_settings_id is the primary key.",
		"Set DB_PASSWORD from the vault; never inline it.",
		"Rust is under /Users/cirocosta/.cargo/bin; prefix PATH with it.",
	} {
		if why, ok := Secret(text); ok {
			t.Errorf("Secret(%q) refused: %s", text, why)
		}
	}
}
