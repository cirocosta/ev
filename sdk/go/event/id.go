package event

import (
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
)

// NewID returns a random id for a session, an input, a turn, or an
// approval: 32 lowercase hex characters.
func NewID() string {
	var b [16]byte
	_, _ = rand.Read(b[:])
	return hex.EncodeToString(b[:])
}

// ValidID reports whether id has the form NewID returns.
func ValidID(id string) bool {
	if len(id) != 32 {
		return false
	}
	for _, c := range id {
		if (c < '0' || c > '9') && (c < 'a' || c > 'f') {
			return false
		}
	}
	return true
}

// ChildID returns the id of the session that the parent's tool call starts,
// so that a retried call finds the same child.
func ChildID(parent, call string) string {
	return derive(parent + "/" + call)
}

// TaskInputID returns the id of the task input submitted to a child, so
// that a retried submission is accepted once.
func TaskInputID(child string) string {
	return derive(child + "/task")
}

// derive returns the first 32 hex characters of the sha256 of s.
func derive(s string) string {
	sum := sha256.Sum256([]byte(s))
	return hex.EncodeToString(sum[:16])
}

// Short returns the prefix of a session id that people see.
func Short(id string) string {
	return id[:min(12, len(id))]
}
