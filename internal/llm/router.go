package llm

import (
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/url"
	"os"
	"path/filepath"
	"strings"

	"github.com/cirocosta/ev/internal/fsutil"
)

// Router provider defaults.
const (
	RouterName         = "ai-model-router"
	RouterDefaultModel = "zai-org/GLM-5.3-Flash"
	// RouterURL is the canonical router API prefix.
	RouterURL = "https://ai-model-router-api.eu.foundations.prod.int.hellofresh.io/v1"
)

// RouterEndpoint permits local fixtures without sending credentials to arbitrary hosts.
func RouterEndpoint(override string) (string, error) {
	if override == "" {
		return RouterURL + "/chat/completions", nil
	}
	u, err := url.Parse(override)
	if err != nil {
		return "", errors.New("invalid EV_ROUTER_URL; use an HTTP loopback API prefix")
	}
	ip := net.ParseIP(u.Hostname())
	if (u.Scheme != "http" && u.Scheme != "https") || u.Opaque != "" || u.User != nil ||
		u.RawQuery != "" ||
		u.ForceQuery ||
		strings.Contains(override, "#") ||
		(u.Hostname() != "localhost" && (ip == nil || !ip.IsLoopback())) {
		return "", errors.New(
			"invalid EV_ROUTER_URL; use an HTTP loopback API prefix without credentials, query, or fragment",
		)
	}
	u.Path = strings.TrimRight(u.Path, "/") + "/chat/completions"
	u.RawPath = ""
	return u.String(), nil
}

// RouterKey reads only ev-owned credentials; explicit selections never fall back.
func RouterKey(home string, getenv func(string) string) (string, error) {
	if home == "" {
		return "", errors.New("missing ev home directory for router credentials")
	}
	data, err := fsutil.ReadPrivate(filepath.Join(home, "router-auth.json"), maxAuthBytes)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return "", fmt.Errorf("read router credentials: %w", err)
	}
	var record struct {
		Source string `json:"source"`
		Key    string `json:"key"`
	}
	if err == nil {
		if json.Unmarshal(data, &record) != nil {
			return "", errors.New("invalid router credentials; fix router-auth.json")
		}
	}
	return routerSelectedKey(record.Source, record.Key, getenv)
}

func routerSelectedKey(source, saved string, getenv func(string) string) (string, error) {
	switch source {
	case "", "auto":
		if getenv != nil {
			if key := getenv("AI_MODEL_ROUTER_KEY"); strings.TrimSpace(key) != "" {
				return key, nil
			}
		}
	case "key":
	case "logged-out":
		return "", errors.New("logged out of router; update router-auth.json to select credentials")
	default:
		return "", errors.New("invalid router credential source; use auto, key, or logged-out")
	}
	if strings.TrimSpace(saved) != "" {
		return saved, nil
	}
	return "", errors.New(
		"missing router key; set AI_MODEL_ROUTER_KEY or save a key in router-auth.json",
	)
}
