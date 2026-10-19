package llm

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/fsutil"
)

const (
	codexClientID = "app_EMoamEEZ73f0CkXaXp7hrann"
	codexTokenURL = "https://auth.openai.com/oauth/token"
	maxAuthBytes  = 64 << 10
)

// useCodexLogin tells how to recover from unusable ev-owned credentials.
// ev has no login command; without its file it reads the Codex CLI login.
func useCodexLogin(path string) string {
	return "delete " + path + " to use the Codex CLI login from codex login"
}

// codexAuth reads ev-owned credentials or a read-only Codex CLI fallback.
// only ev-owned refresh tokens are rotated; the Codex CLI file is never written.
type codexAuth struct {
	home      string
	codexHome string
	client    *http.Client
}

type credentials struct {
	token   string
	account string
}

type codexToken struct {
	LoggedOut    bool      `json:"logged_out,omitzero"`
	AccessToken  string    `json:"access_token"`
	RefreshToken string    `json:"refresh_token"`
	AccountID    string    `json:"account_id"`
	ExpiresAt    time.Time `json:"expires_at"`
}

func (t codexToken) credentials() credentials {
	return credentials{token: t.AccessToken, account: t.AccountID}
}

func (t codexToken) fresh() bool {
	return fresh(t.ExpiresAt)
}

// fresh reports whether a token that expires then stays valid for at least
// a minute, enough for one request.
func fresh(expires time.Time) bool {
	return time.Now().Add(time.Minute).Before(expires)
}

func (a *codexAuth) path() string {
	return filepath.Join(a.home, "codex-auth.json")
}

// credentials returns usable credentials, refreshing owned ones when expired
// or when force reports that the provider rejected them.
func (a *codexAuth) credentials(ctx context.Context, force bool) (credentials, error) {
	if a.home == "" {
		return credentials{}, errors.New("missing ev home directory for Codex credentials")
	}
	token, err := a.loadOwned()
	if errors.Is(err, os.ErrNotExist) {
		return a.external(force)
	}
	if err != nil {
		return credentials{}, err
	}
	if !force && token.fresh() {
		return token.credentials(), nil
	}
	return a.refresh(ctx, token, force)
}

func (a *codexAuth) loadOwned() (codexToken, error) {
	path := a.path()
	data, err := fsutil.ReadPrivate(path, maxAuthBytes)
	if err != nil {
		return codexToken{}, err
	}
	var token codexToken
	if err := json.Unmarshal(data, &token); err != nil {
		return token, errors.New("invalid ev Codex credentials; " + useCodexLogin(path))
	}
	if token.LoggedOut {
		return token, errors.New("logged out of Codex in ev; " + useCodexLogin(path))
	}
	if token.AccessToken == "" || token.RefreshToken == "" || token.AccountID == "" ||
		token.ExpiresAt.IsZero() {
		return token, errors.New("incomplete ev Codex credentials; " + useCodexLogin(path))
	}
	return token, nil
}

// external reads the Codex CLI login, which ev must never rewrite.
func (a *codexAuth) external(force bool) (credentials, error) {
	if a.codexHome == "" {
		return credentials{}, errors.New("missing Codex credentials; run codex login")
	}
	path := filepath.Join(a.codexHome, "auth.json")
	data, err := fsutil.ReadPrivate(path, maxAuthBytes)
	if err != nil {
		return credentials{}, fmt.Errorf("read Codex CLI login; run codex login: %w", err)
	}
	var file struct {
		Tokens struct {
			AccessToken string `json:"access_token"`
			AccountID   string `json:"account_id"`
		} `json:"tokens"`
	}
	if err := json.Unmarshal(data, &file); err != nil {
		return credentials{}, errors.New("invalid Codex CLI credentials; run codex login")
	}
	expires, account, err := tokenClaims(file.Tokens.AccessToken)
	if err != nil || force || !fresh(expires) {
		return credentials{}, errors.New("expired or rejected Codex CLI login; run codex login")
	}
	if file.Tokens.AccountID != "" {
		account = file.Tokens.AccountID
	}
	if account == "" {
		return credentials{}, errors.New("missing account ID in Codex CLI credentials")
	}
	return credentials{token: file.Tokens.AccessToken, account: account}, nil
}

// refresh rotates the owned token under a process lock. another process may
// have refreshed it already, so the file is read again after locking.
func (a *codexAuth) refresh(
	ctx context.Context,
	previous codexToken,
	force bool,
) (credentials, error) {
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	lock, err := fsutil.Lock(ctx, filepath.Join(a.home, "codex-auth.lock"))
	if err != nil {
		return credentials{}, err
	}
	defer func() { _ = lock.Close() }() // closing the file also releases the process lock.
	current, err := a.loadOwned()
	if err != nil {
		return credentials{}, err
	}
	if current.AccessToken != previous.AccessToken || (!force && current.fresh()) {
		return current.credentials(), nil
	}
	token, err := a.exchange(ctx, url.Values{
		"client_id":     {codexClientID},
		"grant_type":    {"refresh_token"},
		"refresh_token": {current.RefreshToken},
	})
	if err != nil {
		return credentials{}, err
	}
	if token.RefreshToken == "" {
		token.RefreshToken = current.RefreshToken
	}
	if token.AccountID == "" {
		token.AccountID = current.AccountID
	}
	data, err := json.Marshal(token)
	if err != nil {
		return credentials{}, err
	}
	if err := fsutil.Replace(ctx, a.path(), data); err != nil {
		return credentials{}, err
	}
	return token.credentials(), nil
}

func (a *codexAuth) exchange(ctx context.Context, values url.Values) (codexToken, error) {
	request, err := http.NewRequestWithContext(
		ctx,
		http.MethodPost,
		codexTokenURL,
		strings.NewReader(values.Encode()),
	)
	if err != nil {
		return codexToken{}, err
	}
	request.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	response, err := a.client.Do(request)
	if err != nil {
		return codexToken{}, fmt.Errorf("exchange Codex credentials: %w", err)
	}
	defer func() { _ = response.Body.Close() }() // read-only response cleanup.
	if response.StatusCode != http.StatusOK {
		return codexToken{}, fmt.Errorf(
			"rejected Codex token refresh (HTTP %d); %s",
			response.StatusCode,
			useCodexLogin(a.path()),
		)
	}
	return decodeCodexToken(response.Body)
}

func decodeCodexToken(reader io.Reader) (codexToken, error) {
	var body struct {
		AccessToken  string `json:"access_token"`
		RefreshToken string `json:"refresh_token"`
		ExpiresIn    int64  `json:"expires_in"`
		IDToken      string `json:"id_token"`
	}
	if err := json.NewDecoder(io.LimitReader(reader, maxAuthBytes)).Decode(&body); err != nil {
		return codexToken{}, errors.New("invalid Codex token response")
	}
	expires, account, err := tokenClaims(body.AccessToken)
	if err != nil {
		return codexToken{}, err
	}
	if account == "" && body.IDToken != "" {
		_, account, _ = tokenClaims(body.IDToken)
	}
	if body.ExpiresIn < 0 || body.ExpiresIn > 366*24*60*60 {
		return codexToken{}, errors.New("invalid Codex token lifetime")
	}
	if body.ExpiresIn > 0 {
		expires = time.Now().Add(time.Duration(body.ExpiresIn) * time.Second)
	}
	return codexToken{
		AccessToken:  body.AccessToken,
		RefreshToken: body.RefreshToken,
		AccountID:    account,
		ExpiresAt:    expires,
	}, nil
}

// tokenClaims reads the expiry and account of a JWT without verifying it;
// it only decides cache freshness, and the provider checks authenticity.
func tokenClaims(token string) (time.Time, string, error) {
	parts := strings.Split(token, ".")
	if len(parts) != 3 {
		return time.Time{}, "", errors.New("invalid JWT format in Codex access token")
	}
	data, err := base64.RawURLEncoding.DecodeString(parts[1])
	if err != nil {
		return time.Time{}, "", errors.New("invalid Codex access-token claims")
	}
	var claims struct {
		Expires int64 `json:"exp"`
		Auth    struct {
			AccountID string `json:"chatgpt_account_id"`
		} `json:"https://api.openai.com/auth"`
	}
	if err := json.Unmarshal(data, &claims); err != nil || claims.Expires <= 0 {
		return time.Time{}, "", errors.New("missing valid expiry in Codex access token")
	}
	return time.Unix(claims.Expires, 0), claims.Auth.AccountID, nil
}

// CodexCredentials gives the ChatGPT subscription credentials that the
// Codex provider uses to other subscription services, such as voice.
type CodexCredentials struct {
	auth *codexAuth
}

// NewCodexCredentials reads credentials as NewCodex does: home is the ev
// configuration directory, codexHome the Codex CLI directory.
func NewCodexCredentials(home, codexHome string) *CodexCredentials {
	client := &http.Client{
		Transport: modelTransport(),
		CheckRedirect: func(*http.Request, []*http.Request) error {
			return http.ErrUseLastResponse
		},
	}
	return &CodexCredentials{auth: &codexAuth{home: home, codexHome: codexHome, client: client}}
}

// Get returns an access token and its account, refreshing ev-owned
// credentials when they expired or when force says the service rejected
// them.
func (c *CodexCredentials) Get(ctx context.Context, force bool) (token, account string, err error) {
	credentials, err := c.auth.credentials(ctx, force)
	return credentials.token, credentials.account, err
}
