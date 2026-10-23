package providerconfig

import "testing"

func TestCapturedConnectionCannotReceiveReplacementDestinationKey(t *testing.T) {
	s := store(t)
	snapshot, err := s.Read()
	if err != nil {
		t.Fatal(err)
	}
	captured := snapshot.Config.Connections[2]
	if err := s.SetAuth(
		providerRevision(t, s),
		captured.ID,
		"key",
		"old-destination-key",
	); err != nil {
		t.Fatal(err)
	}
	snapshot.Config.Connections[2].BaseURL = "https://another.example/v1"
	if _, err := s.Save(snapshot.Revision, snapshot.Config); err != nil {
		t.Fatal(err)
	}
	if err := s.SetAuth(
		providerRevision(t, s),
		captured.ID,
		"key",
		"new-destination-key",
	); err != nil {
		t.Fatal(err)
	}
	if _, err := s.KeyFor(captured); err == nil {
		t.Fatal("captured destination received the replacement destination's key")
	}
	if key, err := s.Key(captured.ID); err != nil || key != "new-destination-key" {
		t.Fatalf("current credentials=%q, %v", key, err)
	}
}
