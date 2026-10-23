package providerconfig

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"time"

	"github.com/cirocosta/ev/internal/fsutil"
)

// ErrConflict requires the caller to reload before retrying a write.
var ErrConflict = errors.New("provider settings changed; reload before saving")

const maxBytes = 1 << 20

// Store reads machine settings without caching mutable files.
type Store struct {
	home, codexHome string
	getenv          func(string) string
	seed            []byte
}

// New copies the migration seed without writing it.
func New(home, codexHome string, getenv func(string) string, seed Config) *Store {
	if getenv == nil {
		getenv = func(string) string { return "" }
	}
	data, _ := json.Marshal(seed)
	return &Store{home: home, codexHome: codexHome, getenv: getenv, seed: data}
}

func decode(data []byte, v any) error {
	d := json.NewDecoder(bytes.NewReader(data))
	d.DisallowUnknownFields()
	if err := d.Decode(v); err != nil {
		return errors.New("invalid provider settings JSON; repair or remove the file")
	}
	if d.Decode(new(any)) != io.EOF {
		return errors.New("invalid provider settings JSON; expected one object")
	}
	return nil
}

func (s *Store) load() (Config, string, error) {
	var c Config
	data, err := fsutil.ReadPrivate(filepath.Join(s.home, "providers.json"), maxBytes)
	if errors.Is(err, os.ErrNotExist) {
		data = s.seed
	} else if err != nil {
		return c, "", errors.New("cannot read private provider settings; check file permissions")
	}
	if err = decode(data, &c); err != nil {
		return c, "", err
	}
	if err = Validate(c); err != nil {
		return c, "", err
	}
	hash := sha256.Sum256(data)
	return c, hex.EncodeToString(hash[:]), nil
}

// Config is the editable nonsecret configuration.
func (s *Store) Config() (Config, error) { c, _, err := s.load(); return c, err }

// Effective reads settings with supported environment overrides.
func (s *Store) Effective() (Config, error) {
	c, err := s.Config()
	if err != nil {
		return c, err
	}
	c, _ = s.overrides(c)
	return c, Validate(c)
}

// Read returns safe settings and local authentication metadata.
func (s *Store) Read() (Snapshot, error) {
	c, rev, err := s.load()
	if err != nil {
		return Snapshot{}, err
	}
	return s.snapshot(c, rev)
}

func (s *Store) snapshot(c Config, rev string) (Snapshot, error) {
	effective, names := s.overrides(c)
	if err := Validate(effective); err != nil {
		return Snapshot{}, err
	}
	snap := Snapshot{
		Revision:  rev,
		Config:    c,
		Effective: effective.Defaults,
		Adapters:  Adapters(),
		Overrides: names,
		Providers: []ProviderInfo{},
	}
	for _, conn := range c.Connections {
		snap.Providers = append(snap.Providers, s.info(conn))
	}
	return snap, nil
}

// Save atomically replaces configuration if its revision matches.
func (s *Store) Save(revision string, c Config) (Snapshot, error) {
	return s.save(revision, func(Config) Config { return c })
}

// SaveDefaults atomically updates defaults while preserving connections.
func (s *Store) SaveDefaults(revision string, d Defaults) (Snapshot, error) {
	return s.save(revision, func(c Config) Config { c.Defaults = d; return c })
}

func (s *Store) save(revision string, update func(Config) Config) (Snapshot, error) {
	lock, err := s.lock()
	if err != nil {
		return Snapshot{}, err
	}
	defer func() { _ = lock.Close() }()
	c, current, err := s.load()
	if err != nil {
		return Snapshot{}, err
	}
	if current != revision {
		return Snapshot{}, ErrConflict
	}
	c = update(c)
	if err = Validate(c); err != nil {
		return Snapshot{}, err
	}
	data, err := json.MarshalIndent(c, "", "  ")
	if err != nil {
		return Snapshot{}, errors.New("cannot encode provider settings")
	}
	if len(data) > maxBytes {
		return Snapshot{}, errors.New("provider settings exceed size limit")
	}
	hash := sha256.Sum256(data)
	snapshot, err := s.snapshot(c, hex.EncodeToString(hash[:]))
	if err != nil {
		return Snapshot{}, err
	}
	if err = fsutil.Replace(
		context.Background(),
		filepath.Join(s.home, "providers.json"),
		data,
	); err != nil {
		return Snapshot{}, errors.New("cannot save private provider settings")
	}
	return snapshot, nil
}

func (s *Store) lock() (*os.File, error) {
	if s.home == "" {
		return nil, errors.New("configure an ev home directory")
	}
	if err := os.MkdirAll(s.home, 0o700); err != nil {
		return nil, errors.New("cannot create provider settings directory")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	file, err := fsutil.Lock(ctx, filepath.Join(s.home, ".providers.lock"))
	if err != nil {
		return nil, errors.New("cannot lock provider settings; retry")
	}
	return file, nil
}

// Resolve selects an enabled effective role.
func (s *Store) Resolve(role string) (Connection, Assignment, error) {
	c, err := s.Effective()
	if err != nil {
		return Connection{}, Assignment{}, err
	}
	a, ok := assignments(&c.Defaults)[role]
	if !ok {
		return Connection{}, Assignment{}, errors.New("unknown provider role")
	}
	if !a.Enabled {
		return Connection{}, *a, errors.New("provider role is disabled")
	}
	for _, conn := range c.Connections {
		if conn.ID == a.Connection {
			return conn, *a, nil
		}
	}
	return Connection{}, *a, errors.New("provider connection is unavailable")
}

func (s *Store) overrides(c Config) (Config, []string) {
	names := []string{}
	set := func(name string, apply func(string)) {
		if v := s.getenv(name); v != "" {
			apply(v)
			names = append(names, name)
		}
	}
	set("EV_PROVIDER", func(v string) { switchWork(&c, v) })
	set("EV_MODEL", func(v string) { c.Defaults.Work.Model = v })
	set("EV_EFFORT", func(v string) { c.Defaults.Work.Effort = v })
	set("EV_ROUTINE_MODEL", func(v string) { c.Defaults.Background.Model = v })
	if s.getenv("EV_ROUTINES") == "off" {
		c.Defaults.Background.Enabled = false
		names = append(names, "EV_ROUTINES")
	}
	if v := s.getenv("EV_JEV"); v == "on" || v == "off" {
		c.Defaults.Decisions.Enabled = v == "on"
		names = append(names, "EV_JEV")
	}
	if s.getenv("EV_ROUTINES") == "off" {
		c.Defaults.Decisions.Enabled = false
	}
	set("EV_VOICE", func(v string) { c.Defaults.Realtime.Voice = v })
	return c, names
}

func switchWork(c *Config, id string) {
	if c.Defaults.Work.Connection == id {
		return
	}
	c.Defaults.Work.Connection = id
	c.Defaults.Work.Model = ""
	for _, conn := range c.Connections {
		if conn.ID == id && len(conn.Models) > 0 {
			c.Defaults.Work.Model = conn.Models[0]
			return
		}
	}
	// a blank model delegates to the runtime's adapter default.
}
