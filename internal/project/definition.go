package project

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"unicode"

	"github.com/cirocosta/ev/internal/repo"
)

var (
	aliasPattern = regexp.MustCompile(`^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$`)
	scpPattern   = regexp.MustCompile(`^(?:[a-zA-Z0-9._-]+@)?[a-zA-Z0-9][a-zA-Z0-9.-]*:[^:]+$`)
)

// Validate rejects unsafe targets without echoing potentially credential-bearing input.
func (d Definition) Validate(alias string) error {
	if !aliasPattern.MatchString(alias) {
		return errors.New(
			"project alias must be 1-64 ASCII letters, digits, dots, underscores or dashes, starting with a letter or digit",
		)
	}
	if !validEndpoint(d.Repository) {
		return errors.New(
			"project repository must be a credential-free HTTPS, SSH, or absolute local endpoint",
		)
	}
	if !validBranch(d.BaseBranch) {
		return errors.New(
			"project base_branch must be a remote branch name, not a revision or refs/ path",
		)
	}
	return nil
}

// CheckLocal reports a local endpoint that names no Git repository on
// this machine, so a mistyped path fails when it is saved, not when a
// session starts. Network endpoints are checked when a session fetches.
func (d Definition) CheckLocal() error {
	path := d.Repository
	if u, err := url.Parse(path); err == nil && u.Scheme == "file" {
		path = u.Path
	}
	if !filepath.IsAbs(path) {
		return nil
	}
	// a work tree has .git; a bare repository has HEAD.
	for _, marker := range []string{".git", "HEAD"} {
		if _, err := os.Stat(filepath.Join(path, marker)); err == nil {
			return nil
		}
	}
	return fmt.Errorf("no Git repository at %s on this machine; check the path", path)
}

// Identity is the grouping/memory key, never a Git target or cache key.
func (d Definition) Identity() string { return repo.Normalize(d.Repository) }

// EndpointHash retains all routing distinctions in the validated endpoint.
func (d Definition) EndpointHash() string {
	sum := sha256.Sum256([]byte(d.Repository))
	return hex.EncodeToString(sum[:])
}

func validEndpoint(endpoint string) bool {
	if endpoint == "" || strings.HasPrefix(endpoint, "-") ||
		strings.ContainsFunc(endpoint, unicode.IsSpace) ||
		strings.ContainsFunc(endpoint, unicode.IsControl) {
		return false
	}
	if filepath.IsAbs(endpoint) {
		return true
	}
	if !strings.Contains(endpoint, "://") {
		return scpPattern.MatchString(endpoint)
	}
	u, err := url.Parse(endpoint)
	if err != nil || u.RawQuery != "" || u.ForceQuery || u.Fragment != "" ||
		strings.Contains(endpoint, "#") ||
		u.Opaque != "" {
		return false
	}
	return validURL(u)
}

func validURL(u *url.URL) bool {
	switch u.Scheme {
	case "file":
		return u.Host == "" && u.User == nil && filepath.IsAbs(u.Path)
	case "https":
		return validNetworkURL(u) && u.User == nil
	case "ssh":
		if u.User != nil {
			if _, password := u.User.Password(); password || u.User.Username() == "" {
				return false
			}
		}
		return validNetworkURL(u)
	default:
		return false
	}
}

func validNetworkURL(u *url.URL) bool {
	return u.Hostname() != "" && !strings.HasPrefix(u.Hostname(), "-") && u.Path != "" &&
		u.Path != "/"
}

func validBranch(branch string) bool {
	if branch == "" || branch == "@" || strings.HasPrefix(branch, "-") ||
		strings.HasPrefix(branch, "refs/") {
		return false
	}
	if strings.ContainsAny(branch, " ~^:?*[\\") ||
		strings.ContainsFunc(branch, unicode.IsControl) ||
		strings.Contains(branch, "..") ||
		strings.Contains(branch, "@{") ||
		strings.HasSuffix(branch, ".") {
		return false
	}
	for part := range strings.SplitSeq(branch, "/") {
		if part == "" || strings.HasPrefix(part, ".") || strings.HasSuffix(part, ".lock") {
			return false
		}
	}
	return true
}
