package mcp

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"syscall"

	"github.com/cirocosta/ev/internal/fsutil"
)

// Decode rejects duplicate keys, unknown fields, trailing data and oversized JSON.
func Decode(data []byte, v any) error {
	if len(data) > configLimit {
		return errors.New("MCP JSON exceeds 1 MiB")
	}
	d := json.NewDecoder(bytes.NewReader(data))
	t, err := d.Token()
	if err != nil || t != json.Delim('{') {
		return errors.New("MCP JSON must be an object")
	}
	if err = checkObject(d); err != nil {
		return err
	}
	if _, err = d.Token(); err != io.EOF {
		return errors.New("MCP JSON has trailing data")
	}
	if err = exactFields(data, reflect.TypeOf(v)); err != nil {
		return err
	}
	d = json.NewDecoder(bytes.NewReader(data))
	d.DisallowUnknownFields()
	if err = d.Decode(v); err != nil {
		return errors.New("invalid MCP JSON fields")
	}
	return nil
}

func checkObject(d *json.Decoder) error {
	seen := map[string]bool{}
	for d.More() {
		t, e := d.Token()
		if e != nil {
			return e
		}
		k, ok := t.(string)
		if !ok || seen[k] {
			return errors.New("duplicate MCP JSON key")
		}
		seen[k] = true
		if e = checkValue(d, 0); e != nil {
			return e
		}
	}
	_, e := d.Token()
	return e
}

func checkValue(d *json.Decoder, depth int) error {
	if depth > 64 {
		return errors.New("MCP JSON nesting exceeds limit")
	}
	t, e := d.Token()
	if e != nil {
		return e
	}
	switch t {
	case json.Delim('{'):
		return checkObjectDepth(d, depth+1)
	case json.Delim('['):
		for d.More() {
			if e = checkValue(d, depth+1); e != nil {
				return e
			}
		}
		_, e = d.Token()
	}
	return e
}

func checkObjectDepth(d *json.Decoder, depth int) error {
	if depth > 64 {
		return errors.New("MCP JSON nesting exceeds limit")
	}
	seen := map[string]bool{}
	for d.More() {
		t, e := d.Token()
		if e != nil {
			return e
		}
		k, ok := t.(string)
		if !ok || seen[k] {
			return errors.New("duplicate MCP JSON key")
		}
		seen[k] = true
		if e = checkValue(d, depth); e != nil {
			return e
		}
	}
	_, e := d.Token()
	return e
}

func readBounded(path string, private bool) ([]byte, error) {
	f, e := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if e != nil {
		return nil, e
	}
	defer func() { _ = f.Close() }()
	st, e := f.Stat()
	if e != nil {
		return nil, e
	}
	if !st.Mode().IsRegular() || st.Size() > configLimit {
		return nil, errors.New("MCP config must be bounded regular file")
	}
	if private && st.Mode().Perm()&0o077 != 0 {
		return nil, errors.New("MCP private file must be accessible only to its owner")
	}
	b, e := io.ReadAll(io.LimitReader(f, configLimit+1))
	if len(b) > configLimit {
		return nil, errors.New("MCP config exceeds limit")
	}
	return b, e
}

func saveJSON(ctx context.Context, path string, v any) error {
	b, e := json.MarshalIndent(v, "", "  ")
	if e != nil {
		return e
	}
	if len(b)+1 > configLimit {
		return errors.New("MCP data exceeds limit")
	}
	return fsutil.Replace(ctx, path, append(b, '\n'))
}

func (c Config) lock(ctx context.Context) (*os.File, error) {
	if c.ProfileDir == "" {
		return nil, errProfileUnavailable
	}
	if e := os.MkdirAll(c.ProfileDir, 0o700); e != nil {
		return nil, e
	}
	return fsutil.Lock(ctx, filepath.Join(c.ProfileDir, "mcp.lock"))
}

func (c Config) mutate(ctx context.Context, fn func(*configFile) error) error {
	l, e := c.lock(ctx)
	if e != nil {
		return e
	}
	defer func() { _ = l.Close() }()
	path := filepath.Join(c.ProfileDir, "mcp.json")
	f, e := loadConfig(path, true)
	if e != nil {
		return e
	}
	if f.Servers == nil {
		f.Servers = map[string]Server{}
	}
	if e = fn(&f); e != nil {
		return e
	}
	if len(f.Servers) > 32 {
		return errors.New("MCP configuration exceeds 32 servers")
	}
	return saveJSON(ctx, path, f)
}

// Save atomically replaces a complete profile definition.
func (c Config) Save(ctx context.Context, name string, s Server) error {
	if e := ValidateServer(name, s); e != nil {
		return e
	}
	return c.mutate(ctx, func(f *configFile) error { f.Servers[name] = s; return nil })
}

// Remove removes only a profile entry.
func (c Config) Remove(ctx context.Context, name string) error {
	return c.mutate(ctx, func(f *configFile) error {
		if _, ok := f.Servers[name]; !ok {
			return errors.New("MCP profile server not found")
		}
		delete(f.Servers, name)
		return nil
	})
}

// Enable changes only a profile entry; disabled overrides retain precedence.
func (c Config) Enable(ctx context.Context, name string, enabled bool) error {
	return c.mutate(ctx, func(f *configFile) error {
		s, ok := f.Servers[name]
		if !ok {
			return errors.New("MCP profile server not found")
		}
		s.Disabled = !enabled
		f.Servers[name] = s
		return nil
	})
}
func trustKey(cwd, name, fp string) string { return cwd + "\n" + name + "\n" + fp }
func (c Config) loadTrust() (map[string]string, error) {
	m := map[string]string{}
	if c.ProfileDir == "" {
		return m, nil
	}
	b, e := readBounded(filepath.Join(c.ProfileDir, "mcp-trust.json"), true)
	if errors.Is(e, os.ErrNotExist) {
		return m, nil
	}
	if e != nil {
		return nil, errors.New("cannot read MCP trust safely")
	}
	if e = Decode(b, &m); e != nil {
		return nil, e
	}
	return m, nil
}

// Trust approves or rejects exactly the inspected project fingerprint.
func (c Config) Trust(ctx context.Context, name, fp, decision string) error {
	if decision != "approve" && decision != "reject" {
		return errors.New("MCP trust decision must be approve or reject")
	}
	l, e := c.lock(ctx)
	if e != nil {
		return e
	}
	defer func() { _ = l.Close() }()
	cwd, e := c.canonical()
	if e != nil {
		return e
	}
	entries, e := c.List(ctx)
	if e != nil {
		return e
	}
	if !matchesProject(entries, name, fp) {
		return errors.New(
			"MCP project definition changed or missing; inspect and retry with current fingerprint",
		)
	}
	m, e := c.loadTrust()
	if e != nil {
		return e
	}
	value := "approved"
	if decision == "reject" {
		value = "rejected"
	}
	m[trustKey(cwd, name, fp)] = value
	return saveJSON(ctx, filepath.Join(c.ProfileDir, "mcp-trust.json"), m)
}

func matchesProject(entries []Entry, name, fp string) bool {
	for _, entry := range entries {
		if entry.Name == name && entry.Source == "project" && entry.Fingerprint == fp {
			return true
		}
	}
	return false
}

// encoding/json admits case-insensitive struct aliases; configuration does not.
func exactFields(data []byte, t reflect.Type) error {
	if t == nil {
		return nil
	}
	for t.Kind() == reflect.Pointer {
		t = t.Elem()
	}
	if reflect.PointerTo(t).Implements(reflect.TypeFor[json.Unmarshaler]()) {
		return nil
	}
	switch t.Kind() {
	case reflect.Struct:
		return exactStructFields(data, t)
	case reflect.Map, reflect.Slice:
		return exactCollection(data, t)

	}
	return nil
}

func exactStructFields(data []byte, t reflect.Type) error {
	var values map[string]json.RawMessage
	if e := json.Unmarshal(data, &values); e != nil {
		return e
	}
	fields := jsonFields(t)
	for name, v := range values {
		ft, ok := fields[name]
		if !ok {
			return errors.New("unknown MCP JSON field")
		}
		if e := exactFields(v, ft); e != nil {
			return e
		}
	}
	return nil
}

func jsonFields(t reflect.Type) map[string]reflect.Type {
	fields := map[string]reflect.Type{}
	for i := range t.NumField() {
		f := t.Field(i)
		name, _, _ := strings.Cut(f.Tag.Get("json"), ",")
		if name == "" {
			name = f.Name
		}
		if f.IsExported() && name != "-" {
			fields[name] = f.Type
		}
	}
	return fields
}

func exactCollection(data []byte, t reflect.Type) error {
	values := []json.RawMessage{}
	if t.Kind() == reflect.Map {
		var m map[string]json.RawMessage
		if e := json.Unmarshal(data, &m); e != nil {
			return e
		}
		for _, v := range m {
			values = append(values, v)
		}
	} else {
		if e := json.Unmarshal(data, &values); e != nil {
			return e
		}
	}
	for _, v := range values {
		if e := exactFields(v, t.Elem()); e != nil {
			return e
		}
	}
	return nil
}
