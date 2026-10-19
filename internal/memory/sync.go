package memory

import (
	"crypto/sha256"
	"encoding/hex"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// Digest sums the versions of one project: two stores hold the same
// versions of it when their digests are equal, whatever the order they
// learned them in.
type Digest struct {
	Count int    `json:"count"`
	Sum   string `json:"sum"`
}

// digest is a Digest being summed: the XOR of each version's hash.
type digest struct {
	count int
	sum   [16]byte
}

func (d *digest) add(v event.Version) {
	h := sha256.Sum256([]byte(versionKey(v)))
	for i := range d.sum {
		d.sum[i] ^= h[i]
	}
	d.count++
}

// versionKey names a version: versions never change, so two with one
// key are the same.
func versionKey(v event.Version) string {
	return v.ID + "|" + v.Updated.UTC().
		Format(time.RFC3339Nano) +
		"|" + v.By.Machine + "|" + v.Change
}

// Digests sums the versions of each project the store holds, by key.
func (s *Store) Digests() map[string]Digest {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make(map[string]Digest, len(s.digests))
	for key, d := range s.digests {
		out[key] = Digest{Count: d.count, Sum: hex.EncodeToString(d.sum[:])}
	}
	return out
}

// Steward names the machine that tidies a project: the first by name of
// those that wrote its versions, which every server that holds them
// agrees on.
func (s *Store) Steward(key string) string {
	s.mu.Lock()
	defer s.mu.Unlock()
	steward := ""
	for _, v := range s.versions {
		if v.Level == event.LevelProject && v.Scope == key && v.By.Machine != "" &&
			(steward == "" || v.By.Machine < steward) {
			steward = v.By.Machine
		}
	}
	return steward
}

// ProjectVersions returns every version of a project's facts, in the
// order the store learned them.
func (s *Store) ProjectVersions(key string) []event.Version {
	s.mu.Lock()
	defer s.mu.Unlock()
	var out []event.Version
	for _, v := range s.versions {
		if v.Level == event.LevelProject && v.Scope == key {
			v.Seq = 0
			out = append(out, v)
		}
	}
	return out
}

// Merge stores the project versions that another server holds and this
// one lacks, history included, and returns how many it stored. Versions
// that are not project facts, are malformed, or look like secrets are
// skipped: a peer is trusted no more than a model.
func (s *Store) Merge(versions []event.Version) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	merged := 0
	for _, v := range versions {
		if !s.mergeable(v) {
			continue
		}
		v.Seq = 0
		if _, err := s.writeLocked(v); err != nil {
			return merged, err
		}
		merged++
	}
	return merged, nil
}

func (s *Store) mergeable(v event.Version) bool {
	if v.Level != event.LevelProject || v.Scope == "" || !ValidID(v.ID) || v.Updated.IsZero() {
		return false
	}
	if _, err := CheckText(v.Text); err != nil {
		return false
	}
	if _, err := checkTags(v.Tags); err != nil || checkReason(v.Reason) != nil {
		return false
	}
	return !s.known[versionKey(v)]
}
