package server

import (
	"github.com/cirocosta/ev/internal/providerconfig"
	"testing"
)

func providerRevision(t *testing.T, store *providerconfig.Store) string {
	t.Helper()
	snapshot, err := store.Read()
	if err != nil {
		t.Fatal(err)
	}
	return snapshot.Revision
}
