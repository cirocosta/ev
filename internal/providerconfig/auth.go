package providerconfig

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"

	"github.com/cirocosta/ev/internal/fsutil"
)

type authRecord struct {
	Source      string `json:"source"`
	Adapter     string `json:"adapter,omitempty"`
	Destination string `json:"destination,omitempty"`
	Key         string `json:"key,omitempty"`
}

func (s *Store) connection(id string) (Connection, error) {
	c, err := s.Config()
	if err != nil {
		return Connection{}, err
	}
	for _, conn := range c.Connections {
		if conn.ID == id {
			return conn, nil
		}
	}
	return Connection{}, errors.New("unknown provider connection")
}

func (s *Store) authPath(
	id string,
) string {
	return filepath.Join(s.home, "provider-"+id+"-auth.json")
}

func readAuth(path string) (authRecord, error) {
	data, err := fsutil.ReadPrivate(path, 64<<10)
	if errors.Is(err, os.ErrNotExist) {
		return authRecord{Source: "auto"}, nil
	}
	if err != nil {
		return authRecord{}, errors.New("cannot read private provider credentials")
	}
	var r authRecord
	if json.Unmarshal(data, &r) != nil {
		return r, errors.New("invalid provider credentials; select credentials again")
	}
	if r.Source == "" {
		r.Source = "auto"
	}
	switch r.Source {
	case "auto", "key", "logged-out":
		return r, nil
	default:
		return r, errors.New("invalid provider credential source")
	}
}

// SetAuth selects private credentials without modifying external logins.
func (s *Store) SetAuth(revision, id, source, key string) error {
	lock, err := s.lock()
	if err != nil {
		return err
	}
	defer func() { _ = lock.Close() }()
	config, current, err := s.load()
	if err != nil {
		return err
	}
	if revision != current {
		return ErrConflict
	}
	var c Connection
	for _, conn := range config.Connections {
		if conn.ID == id {
			c = conn
			break
		}
	}
	if c.ID == "" {
		return errors.New("unknown provider connection")
	}
	record, err := selectAuth(c.Adapter, source, key)
	if err != nil {
		return err
	}
	record.Adapter, record.Destination = c.Adapter, c.BaseURL
	data, _ := json.Marshal(record)
	if fsutil.Replace(context.Background(), s.authPath(id), data) != nil {
		return errors.New("cannot save private provider credentials")
	}
	return nil
}

// Key reads selected credentials without network access.
func (s *Store) Key(id string) (string, error) {
	c, err := s.connection(id)
	if err != nil {
		return "", err
	}
	return s.KeyFor(c)
}

// KeyFor binds credentials to the task's captured nonsecret connection, even
// when another writer changes the current configuration before this read.
func (s *Store) KeyFor(c Connection) (string, error) {
	if err := validateConnection(c); err != nil {
		return "", err
	}
	_, key, err := s.credentials(c)
	return key, err
}

func (s *Store) credentials(c Connection) (string, string, error) {
	r, err := readAuth(s.authPath(c.ID))
	if err != nil {
		return "unavailable", "", err
	}
	if r.Source != "auto" && (r.Adapter != c.Adapter || r.Destination != c.BaseURL) {
		return "unavailable", "", errors.New(
			"credentials belong to another connection; select credentials again",
		)
	}
	switch r.Source {
	case "logged-out":
		return r.Source, "", errors.New("provider is logged out; select credentials")
	case "key":
		if strings.TrimSpace(r.Key) != "" {
			return "key", r.Key, nil
		}
		return "key", "", errors.New("saved API key is empty")
	}
	return s.autoCredentials(c)
}

func (s *Store) autoCredentials(c Connection) (string, string, error) {
	if c.Adapter == "codex" {
		return s.codexMetadata()
	}
	if c.Adapter == "claude" {
		return "cli", "", errors.New("use claude auth status to check the external CLI login")
	}
	id := c.Adapter
	if c.Adapter == "router" {
		id = "ai-model-router"
	}
	if c.ID != id {
		return "auto", "", errors.New("save an API key for this connection")
	}
	return s.builtinKey(c.Adapter)
}

func (s *Store) builtinKey(id string) (string, string, error) {
	env := map[string]string{"router": "AI_MODEL_ROUTER_KEY", "openrouter": "OPENROUTER_API_KEY"}[id]
	if id != "router" && id != "openrouter" && id != "typesafe" {
		return "auto", "", errors.New("save an API key for this connection")
	}
	r, err := readAuth(s.builtinAuthPath(id))
	if err != nil {
		return "auto", "", err
	}
	if r.Source == "logged-out" {
		return r.Source, "", errors.New("provider is logged out; select credentials")
	}
	if r.Source == "auto" && env != "" {
		if key := s.getenv(env); strings.TrimSpace(key) != "" {
			return "environment", key, nil
		}
	}
	if strings.TrimSpace(r.Key) != "" {
		return "key", r.Key, nil
	}
	return "auto", "", errors.New("configure an API key for this provider")
}

func (s *Store) codexMetadata() (string, string, error) {
	path := filepath.Join(s.home, "codex-auth.json")
	data, err := fsutil.ReadPrivate(path, 64<<10)
	external := errors.Is(err, os.ErrNotExist)
	if external && s.codexHome != "" {
		data, err = fsutil.ReadPrivate(filepath.Join(s.codexHome, "auth.json"), 64<<10)
	}
	if err != nil {
		return "subscription", "", errors.New("run codex login to configure the subscription")
	}
	var r struct {
		LoggedOut   bool   `json:"logged_out"`
		AccessToken string `json:"access_token"`
		Tokens      struct {
			AccessToken string `json:"access_token"`
		} `json:"tokens"`
	}
	if json.Unmarshal(data, &r) != nil || r.LoggedOut {
		return "subscription", "", errors.New("check the Codex subscription login")
	}
	token := r.AccessToken
	if external {
		token = r.Tokens.AccessToken
	}
	if token == "" {
		return "subscription", "", errors.New("run codex login to configure the subscription")
	}
	return "subscription", token, nil
}

func (s *Store) info(c Connection) ProviderInfo {
	info := ProviderInfo{
		ID:      c.ID,
		Name:    c.Name,
		Adapter: c.Adapter,
		Models:  append([]string{}, c.Models...),
	}
	for _, a := range Adapters() {
		if a.ID == c.Adapter {
			info.Capabilities = a.Capabilities
		}
	}
	source, _, err := s.credentials(c)
	info.AuthSource = source
	info.AuthConfigured = err == nil
	if err != nil {
		info.Problem = err.Error()
	}
	return info
}

func selectAuth(adapter, source, key string) (authRecord, error) {
	if source == "" {
		source = "key"
	}
	switch source {
	case "key":
		if adapter == "codex" || adapter == "claude" {
			return authRecord{}, errors.New("use the external subscription CLI login")
		}
		if strings.TrimSpace(key) == "" || len(key) > 32<<10 {
			return authRecord{}, errors.New("provide a nonempty API key within the size limit")
		}
	case "auto", "logged-out":
		key = ""
	default:
		return authRecord{}, errors.New("select key, auto, or logged-out credentials")
	}
	return authRecord{Source: source, Key: key}, nil
}

// legacy key paths are local migration inputs, never editable provider settings.
func (s *Store) builtinAuthPath(id string) string {
	fallback := filepath.Join(s.home, id+"-auth.json")
	if id != "typesafe" {
		return fallback
	}
	if _, err := os.Lstat(
		filepath.Join(s.home, "providers.json"),
	); !errors.Is(
		err,
		os.ErrNotExist,
	) {
		return fallback
	}
	data, err := fsutil.ReadPrivate(filepath.Join(s.home, "settings.json"), maxBytes)
	if err != nil {
		return fallback
	}
	var settings struct {
		Routines struct {
			Jev struct {
				KeyFile string `json:"key_file"`
			} `json:"jev"`
		} `json:"routines"`
	}
	if json.Unmarshal(data, &settings) != nil || settings.Routines.Jev.KeyFile == "" {
		return fallback
	}
	return settings.Routines.Jev.KeyFile
}
