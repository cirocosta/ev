package server

import (
	"testing"

	"github.com/cirocosta/ev/internal/providerconfig"
)

func providerRevision(t *testing.T, store *providerconfig.Store) string {
	t.Helper()
	snapshot, err := store.Read()
	if err != nil {
		t.Fatal(err)
	}
	return snapshot.Revision
}
