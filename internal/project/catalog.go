// Package project reads user-maintained project definitions without Git side effects.
package project

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"slices"
)

// Definition keeps the Git endpoint separate from the default remote branch.
type Definition struct {
	Repository string `json:"repository"`
	BaseBranch string `json:"base_branch"`
}

// Load reads one settings snapshot. Unrelated settings are left to their owners.
// A missing file or projects section is an empty catalog, not a configuration error.
func Load(path string) (map[string]Definition, error) {
	data, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return map[string]Definition{}, nil
	}
	if err != nil {
		return nil, fmt.Errorf("%s: cannot read settings; check file access", path)
	}
	catalog, err := decode(data)
	if err != nil {
		return nil, fmt.Errorf("%s: %s; correct project settings", path, err)
	}
	return catalog, nil
}

func decode(data []byte) (map[string]Definition, error) {
	if err := uniqueJSON(data); err != nil {
		return nil, errors.New("invalid JSON or duplicate settings keys")
	}
	var settings map[string]json.RawMessage
	if err := json.Unmarshal(data, &settings); err != nil || settings == nil {
		return nil, errors.New("settings must be an object")
	}
	catalog := map[string]Definition{}
	raw, ok := settings["projects"]
	if !ok {
		return catalog, nil
	}
	return decodeProjects(raw)
}

func decodeProjects(raw []byte) (map[string]Definition, error) {
	catalog := map[string]Definition{}
	var entries map[string]json.RawMessage
	if err := json.Unmarshal(raw, &entries); err != nil || entries == nil {
		return nil, errors.New("projects must be an object")
	}
	aliases := make([]string, 0, len(entries))
	for alias := range entries {
		aliases = append(aliases, alias)
	}
	slices.Sort(aliases)
	for _, alias := range aliases {
		var def Definition
		dec := json.NewDecoder(bytes.NewReader(entries[alias]))
		dec.DisallowUnknownFields()
		if err := dec.Decode(&def); err != nil {
			return nil, errors.New(
				"project definitions require repository and base_branch strings only",
			)
		}
		if err := def.Validate(alias); err != nil {
			return nil, err
		}
		catalog[alias] = def
	}
	return catalog, nil
}

// uniqueJSON checks keys before unmarshalling, which otherwise silently keeps the last value.
func uniqueJSON(data []byte) error {
	dec := json.NewDecoder(bytes.NewReader(data))
	if err := jsonValue(dec); err != nil {
		return err
	}
	if _, err := dec.Token(); err != io.EOF {
		return errors.New("trailing JSON")
	}
	return nil
}

func jsonValue(dec *json.Decoder) error {
	token, err := dec.Token()
	if err != nil {
		return err
	}
	delim, ok := token.(json.Delim)
	if !ok {
		return nil
	}
	switch delim {
	case '{':
		if err := jsonObject(dec); err != nil {
			return err
		}
	case '[':
		for dec.More() {
			if err := jsonValue(dec); err != nil {
				return err
			}
		}
	default:
		return errors.New("unexpected delimiter")
	}
	_, err = dec.Token()
	return err
}

func jsonObject(dec *json.Decoder) error {
	seen := map[string]bool{}
	for dec.More() {
		key, err := dec.Token()
		if err != nil {
			return err
		}
		name, ok := key.(string)
		if !ok || seen[name] {
			return errors.New("duplicate key")
		}
		seen[name] = true
		if err := jsonValue(dec); err != nil {
			return err
		}
	}
	return nil
}
