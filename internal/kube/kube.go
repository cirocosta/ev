// Package kube runs retained subagent workers through explicitly scoped kubectl commands.
package kube

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os/exec"
	"reflect"
	"regexp"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

const (
	ownerLabel = "ev.cirocosta.dev/owner"
	childLabel = "ev.cirocosta.dev/child"
)

// Config defines the explicit cluster scope and worker settings.
type Config struct {
	Context, Namespace, Image string
	Key                       []byte
	Model, Effort             string
	Window                    int
}

// Cluster manages retained workers in one namespace.
type Cluster struct {
	config Config
	owner  string
}

// New validates the worker configuration before any cluster access.
func New(c Config) (*Cluster, error) {
	if strings.TrimSpace(c.Image) == "" || len(c.Key) < 32 {
		return nil, fmt.Errorf(
			"kubernetes requires context, namespace, image, and a key of at least 32 bytes",
		)
	}
	if err := validateScope(c); err != nil {
		return nil, err
	}
	if strings.TrimSpace(c.Model) == "" || strings.TrimSpace(c.Effort) == "" || c.Window <= 0 {
		return nil, fmt.Errorf(
			"kubernetes requires a nonblank model and effort and a positive context window",
		)
	}
	c.Key = bytes.Clone(c.Key)
	sum := sha256.Sum256(c.Key)
	return &Cluster{config: c, owner: hex.EncodeToString(sum[:])[:63]}, nil
}

var namespacePattern = regexp.MustCompile(`^[a-z0-9]([-a-z0-9]*[a-z0-9])?$`)

func validateScope(c Config) error {
	if strings.TrimSpace(c.Context) == "" || strings.Contains(c.Context, "/") {
		return fmt.Errorf("kubernetes context must be nonblank and cannot contain a slash")
	}
	if len(c.Namespace) > 63 || !namespacePattern.MatchString(c.Namespace) {
		return fmt.Errorf(
			"kubernetes namespace must be a DNS label of 1 to 63 lowercase letters, digits, or hyphens, starting and ending with a letter or digit",
		)
	}
	return nil
}

// Name returns the unambiguous target selector.
func (c *Cluster) Name() string { return "kubernetes/" + c.config.Context + "/" + c.config.Namespace }

func (c *Cluster) args(args ...string) []string {
	return append(
		[]string{
			"--context",
			c.config.Context,
			"--namespace",
			c.config.Namespace,
			"--request-timeout=15s",
		},
		args...)
}

func (c *Cluster) run(ctx context.Context, input []byte, args ...string) ([]byte, error) {
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, "kubectl", c.args(args...)...)
	cmd.Stdin = bytes.NewReader(input)
	out, err := cmd.CombinedOutput()
	if err != nil {
		return nil, fmt.Errorf("kubectl %s: %w: %s", args[0], err, strings.TrimSpace(string(out)))
	}
	return out, nil
}

func (c *Cluster) token(child string) string {
	h := hmac.New(sha256.New, c.config.Key)
	h.Write([]byte(child))
	return hex.EncodeToString(h.Sum(nil))
}
func name(child string) string { return "ev-" + child }
func valid(child string) error {
	if !event.ValidID(child) {
		return fmt.Errorf("child must be a full 32-character lowercase hexadecimal session ID")
	}
	return nil
}

type object map[string]any

func (c *Cluster) get(ctx context.Context, kind, child string) (object, error) {
	out, err := c.run(ctx, nil, "get", kind, name(child), "--ignore-not-found", "-o", "json")
	if err != nil || len(bytes.TrimSpace(out)) == 0 {
		return nil, err
	}
	var o object
	err = json.Unmarshal(out, &o)
	return o, err
}

func (c *Cluster) owned(o object, child string) error {
	expected := object{
		"metadata": object{
			"name":      name(child),
			"namespace": c.config.Namespace,
			"labels":    object{ownerLabel: c.owner, childLabel: child},
		},
	}
	if !contains(o, expected) {
		return fmt.Errorf("refusing resource %s: ownership or identity mismatch", name(child))
	}
	return nil
}

// contains permits API-server defaults, but requires every requested identity field.
func contains(got, want any) bool {
	if wm, ok := asMap(want); ok {
		return containsMap(got, wm)
	}
	if ws, ok := want.([]any); ok {
		return containsSlice(got, ws)
	}
	return reflect.DeepEqual(got, want)
}

func asMap(v any) (map[string]any, bool) {
	switch m := v.(type) {
	case object:
		return map[string]any(m), true
	case map[string]any:
		return m, true
	default:
		return nil, false
	}
}

func containsMap(got any, want map[string]any) bool {
	gm, ok := asMap(got)
	if !ok {
		return false
	}
	for k, v := range want {
		if !contains(gm[k], v) {
			return false
		}
	}
	return true
}

func containsSlice(got any, want []any) bool {
	gs, ok := got.([]any)
	if !ok || len(gs) != len(want) {
		return false
	}
	for i, v := range want {
		if !contains(gs[i], v) {
			return false
		}
	}
	return true
}

func (c *Cluster) verify(o, want object, child string) error {
	if err := c.owned(o, child); err != nil {
		return err
	}
	if !contains(o, want) {
		return fmt.Errorf(
			"refusing resource %s: worker identity differs from configuration",
			name(child),
		)
	}
	return nil
}

func (c *Cluster) ensure(ctx context.Context, kind, child string, want object) error {
	existing, err := c.get(ctx, kind, child)
	if err != nil {
		return err
	}
	if existing != nil {
		return c.verify(existing, want, child)
	}
	data, _ := json.Marshal(want)
	_, createErr := c.run(ctx, data, "create", "-f", "-")
	if createErr == nil {
		return nil
	}
	// re-read after any failed create: a concurrent creator may have won.
	existing, err = c.get(ctx, kind, child)
	if err != nil || existing == nil {
		return createErr
	}
	return c.verify(existing, want, child)
}

// ErrStateLost indicates that retained worker storage is missing.
var ErrStateLost = errors.New("worker PVC is missing; recovery state is lost")

// Reconnect restores a worker only when its verified retained PVC exists.
func (c *Cluster) Reconnect(ctx context.Context, child string) (*Connection, error) {
	return c.connect(ctx, child, true, true)
}

// Connect finds or creates a worker and opens a local tunnel.
func (c *Cluster) Connect(ctx context.Context, child string, create bool) (*Connection, error) {
	return c.connect(ctx, child, create, false)
}

func (c *Cluster) connect(
	ctx context.Context,
	child string,
	create, recovering bool,
) (*Connection, error) {
	if err := valid(child); err != nil {
		return nil, err
	}
	manifests := c.manifests(child)
	if err := c.prepare(ctx, child, create, recovering, manifests); err != nil {
		return nil, err
	}
	if err := c.wait(ctx, child); err != nil {
		return nil, err
	}
	return c.forward(ctx, child)
}

func (c *Cluster) prepare(
	ctx context.Context,
	child string,
	create, recovering bool,
	manifests map[string]object,
) error {
	existing := make(map[string]object)
	for _, kind := range []string{"pod", "pvc", "secret"} {
		o, err := c.getVerified(ctx, kind, child, manifests[kind])
		if err != nil {
			return err
		}
		existing[kind] = o
	}
	if err := checkRecovery(existing, create, recovering); err != nil {
		return err
	}
	if !create {
		return nil
	}
	kinds := []string{"pvc", "secret", "pod"}
	if recovering {
		kinds = []string{"secret", "pod"}
	}
	for _, kind := range kinds {
		if err := c.ensure(ctx, kind, child, manifests[kind]); err != nil {
			return err
		}
	}
	return nil
}

func (c *Cluster) getVerified(
	ctx context.Context,
	kind, child string,
	want object,
) (object, error) {
	o, err := c.get(ctx, kind, child)
	if err != nil {
		return nil, err
	}
	if o != nil {
		if err = c.verify(o, want, child); err != nil {
			return nil, err
		}
	}
	return o, nil
}

func checkRecovery(existing map[string]object, create, recovering bool) error {
	if existing["pvc"] == nil &&
		(recovering || existing["pod"] != nil || existing["secret"] != nil) {
		return ErrStateLost
	}
	if create {
		return nil
	}
	for _, kind := range []string{"pod", "pvc", "secret"} {
		if existing[kind] == nil {
			return fmt.Errorf("worker %s does not exist", kind)
		}
	}
	return nil
}

func (c *Cluster) wait(ctx context.Context, child string) error {
	ctx, cancel := context.WithTimeout(ctx, 120*time.Second)
	defer cancel()
	for {
		o, err := c.get(ctx, "pod", child)
		if err != nil {
			return err
		}
		running, err := c.running(o, child)
		if err != nil {
			return err
		}
		if running {
			return nil
		}
		select {
		case <-ctx.Done():
			return fmt.Errorf("waiting for worker scheduling: %w", ctx.Err())
		case <-time.After(500 * time.Millisecond):
		}
	}
}

func (c *Cluster) running(o object, child string) (bool, error) {
	if o == nil {
		return false, fmt.Errorf("worker pod disappeared")
	}
	if err := c.owned(o, child); err != nil {
		return false, err
	}
	status, _ := o["status"].(map[string]any)
	phase, _ := status["phase"].(string)
	switch phase {
	case "Running":
		return true, nil
	case "Failed", "Succeeded":
		return false, fmt.Errorf("worker pod is terminal (%s): %v", phase, status)
	}
	return false, nil
}

// List reports only resources owned by this installation.
func (c *Cluster) List(ctx context.Context) (string, error) {
	out, err := c.run(
		ctx,
		nil,
		"get",
		"pods,persistentvolumeclaims,secrets",
		"-l",
		ownerLabel+"="+c.owner,
		"-o",
		"wide",
	)
	return string(out), err
}

// Delete removes the worker and its recovery state. All objects are checked first.
func (c *Cluster) Delete(ctx context.Context, child string) error {
	if err := valid(child); err != nil {
		return err
	}
	uids := make(map[string]string)
	for _, kind := range []string{"pods", "persistentvolumeclaims", "secrets"} {
		uid, err := c.deletionUID(ctx, kind, child)
		if err != nil {
			return err
		}
		uids[kind] = uid
	}
	for _, kind := range []string{"pods", "persistentvolumeclaims", "secrets"} {
		if uids[kind] == "" {
			continue
		}
		options, _ := json.Marshal(
			object{
				"apiVersion":        "v1",
				"kind":              "DeleteOptions",
				"preconditions":     object{"uid": uids[kind]},
				"propagationPolicy": "Background",
			},
		)
		path := "/api/v1/namespaces/" + url.PathEscape(
			c.config.Namespace,
		) + "/" + kind + "/" + name(
			child,
		)
		if _, err := c.run(ctx, options, "delete", "--raw", path, "-f", "-"); err != nil {
			return err
		}
	}
	return nil
}

// deletionUID pins deletion to the checked object, not a racing replacement.
func (c *Cluster) deletionUID(ctx context.Context, kind, child string) (string, error) {
	o, err := c.get(ctx, kind, child)
	if err != nil || o == nil {
		return "", err
	}
	if err = c.owned(o, child); err != nil {
		return "", err
	}
	metadata, _ := asMap(o["metadata"])
	uid, _ := metadata["uid"].(string)
	if uid == "" {
		return "", fmt.Errorf("refusing to delete %s without its API UID", name(child))
	}
	return uid, nil
}
func secretData(token string) string { return base64.StdEncoding.EncodeToString([]byte(token)) }
