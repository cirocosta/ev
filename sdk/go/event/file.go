package event

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"path/filepath"
	"unicode/utf8"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func (s *State) applyFileEdit(e Event) error {
	f := e.FileEdit
	if f == nil || f.Client == "" || s.Closed || s.Turn != "" {
		return errors.New("file edit needs a client and an idle open session")
	}
	if err := checkEdit(f.Edit); err != nil {
		return err
	}
	if s.touched == nil {
		s.touched = make(map[string]bool)
	}
	s.touched[f.Edit.Path] = true
	s.Messages = append(s.Messages, Message{Message: llm.Message{
		Role: llm.User,
		Text: fmt.Sprintf(
			"The user saved %q in the native file editor (%d lines added, %d removed; content hash %s). Read the file before editing it again.",
			f.Edit.Path,
			f.Edit.Added,
			f.Edit.Removed,
			f.Edit.AfterHash,
		),
	}})
	return nil
}

func checkEdit(f EditFacts) error {
	if !filepath.IsAbs(f.Path) || filepath.Clean(f.Path) != f.Path || f.Created || f.Added < 0 ||
		f.Removed < 0 {
		return errors.New("invalid file edit facts")
	}
	if !validHash(f.BeforeHash) || !validHash(f.AfterHash) {
		return errors.New("file edit needs content hashes")
	}
	if len(f.Before) > MaxBefore || !utf8.ValidString(f.Before) {
		return errors.New("invalid file edit baseline")
	}
	if f.Before != "" && baselineHash(f.Before) != f.BeforeHash {
		return errors.New("file edit baseline hash mismatch")
	}
	return nil
}

func validHash(s string) bool {
	if len(s) != 16 {
		return false
	}
	for i := range len(s) {
		if c := s[i]; (c < '0' || c > '9') && (c < 'a' || c > 'f') {
			return false
		}
	}
	return true
}

func baselineHash(s string) string {
	sum := sha256.Sum256([]byte(s))
	return hex.EncodeToString(sum[:8])
}
