package server

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestHistoricalProviderDoesNotFollowCatalogOrder(t *testing.T) {
	models := Models{Providers: []Provider{{Name: "custom", Models: []string{"custom-model"}}}}
	got, err := models.Select(event.Settings{Model: "old-codex-model"}, "custom", "")
	if err != nil || got.Provider != "custom" || got.Model != "custom-model" {
		t.Fatalf("switch after Codex removal=%+v %v", got, err)
	}
	if _, err := models.Select(event.Settings{Model: "old-codex-model"}, "codex", ""); err == nil {
		t.Fatal("removed Codex silently accepted")
	}
	if got := models.Of(""); len(got) != 0 {
		t.Fatalf("historical Codex offered another connection's models: %v", got)
	}
}
