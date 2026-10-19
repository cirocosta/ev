// Package skill discovers reusable instructions and reads their resources.
package skill

import (
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"syscall"
	"unicode/utf8"
)

// MaxBytes keeps a full skill within the tool result limit.
const MaxBytes = 64 << 10

// Skill identifies instructions by their canonical file location.
type Skill struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	Path        string `json:"path"`
}

// Read reads an exact catalog location or a resource beneath its directory.
func Read(catalog []Skill, location, resource string) (string, error) {
	for _, skill := range catalog {
		if skill.Path == location {
			return readResource(skill, resource)
		}
	}
	return "", errors.New("skill location is not in the catalog; copy an advertised path exactly")
}

func readResource(skill Skill, resource string) (string, error) {
	root, err := os.OpenRoot(filepath.Dir(skill.Path))
	if err != nil {
		return "", err
	}
	defer func() { _ = root.Close() }()
	if resource == "" {
		resource = filepath.Base(skill.Path)
	}
	file, err := root.OpenFile(resource, os.O_RDONLY|syscall.O_NONBLOCK, 0)
	if err != nil {
		return "", err
	}
	defer func() { _ = file.Close() }()
	return readFile(file)
}

func readFile(file *os.File) (string, error) {
	info, err := file.Stat()
	if err != nil {
		return "", err
	}
	if !info.Mode().IsRegular() || info.Size() > MaxBytes {
		return "", fmt.Errorf(
			"skill file must be regular and at most %d bytes; split it into resources",
			MaxBytes,
		)
	}
	data, err := io.ReadAll(io.LimitReader(file, MaxBytes+1))
	if err != nil {
		return "", err
	}
	if len(data) > MaxBytes || !utf8.Valid(data) {
		return "", errors.New("skill file is too large or is not UTF-8; use a smaller UTF-8 file")
	}
	return string(data), nil
}
