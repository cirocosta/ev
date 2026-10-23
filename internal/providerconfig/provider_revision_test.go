package providerconfig

import (
	"testing"
)

func providerRevision(t *testing.T, store *Store) string {
	t.Helper()
	snapshot, err := store.Read()
	if err != nil {
		t.Fatal(err)
	}
	return snapshot.Revision
}
