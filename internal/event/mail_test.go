package event

import (
	"encoding/json"
	"os"
	"strings"
	"testing"
)

func TestMailWireFixtureMatchesCanonicalGoEnvelope(t *testing.T) {
	data, err := os.ReadFile("../../view/crates/ev-protocol/tests/fixtures/mail.json")
	if err != nil {
		t.Fatal(err)
	}
	var mail Mail
	if err := json.Unmarshal(data, &mail); err != nil {
		t.Fatal(err)
	}
	if err := mail.Check(); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(mail.Context, `\b\f`) ||
		!strings.Contains(mail.Context, `\u003c\u003e\u0026`) {
		t.Fatal("fixture must exercise Go control and HTML escaping")
	}
}
