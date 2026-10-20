package cli

import (
	"cmp"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/fsutil"
	"github.com/cirocosta/ev/internal/kube"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/subagent"
)

type kubeSettings struct {
	Context   string `json:"context"`
	Namespace string `json:"namespace"`
	Image     string `json:"image"`
	Model     string `json:"model"`
	Effort    string `json:"effort"`
}

func (p paths) kubernetes() (*kubeSettings, error) {
	data, err := os.ReadFile(filepath.Join(p.ConfigDir, "settings.json"))
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var file struct {
		Kubernetes *kubeSettings `json:"kubernetes"`
	}
	if err := json.Unmarshal(data, &file); err != nil {
		return nil, fmt.Errorf("read Kubernetes settings: %w", err)
	}
	return file.Kubernetes, nil
}

// kubernetesKey is separate from the host's API token. its stable identity
// scopes resources and derives control tokens for individual workers.
func (p paths) kubernetesKey(ctx context.Context) ([]byte, error) {
	path := filepath.Join(p.State, "kubernetes-key")
	if err := os.MkdirAll(p.State, 0o700); err != nil {
		return nil, err
	}
	lock, err := fsutil.Lock(ctx, path+".lock")
	if err != nil {
		return nil, err
	}
	defer func() { _ = lock.Close() }()
	data, err := fsutil.ReadPrivate(path, 128)
	if err == nil {
		key, err := hex.DecodeString(strings.TrimSpace(string(data)))
		if err != nil || len(key) != 32 {
			return nil, errors.New(
				"invalid Kubernetes identity key; restore it from the original EV_STATE",
			)
		}
		return key, nil
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return nil, err
	}
	key := make([]byte, 32)
	_, _ = rand.Read(key)
	return key, fsutil.Replace(ctx, path, []byte(hex.EncodeToString(key)+"\n"))
}

func (a *app) kubernetes(ctx context.Context) (*kube.Cluster, llm.Provider, error) {
	settings, err := a.paths.kubernetes()
	if err != nil || settings == nil {
		return nil, nil, err
	}
	key, err := a.paths.kubernetesKey(ctx)
	if err != nil {
		return nil, nil, err
	}
	defaults := a.paths.defaults(a.io.Getenv)
	if defaults.Provider != "" && defaults.Provider != codexName {
		defaults.Model, defaults.Effort = defaultModel, defaultEffort
	}
	model := cmp.Or(settings.Model, defaults.Model, defaultModel)
	effort := cmp.Or(settings.Effort, defaults.Effort, defaultEffort)
	cluster, err := kube.New(kube.Config{
		Context: settings.Context, Namespace: settings.Namespace, Image: settings.Image,
		Key: key, Model: model, Effort: effort, Window: a.paths.window(model),
	})
	if err != nil {
		return nil, nil, err
	}
	provider, err := a.codex()(event.Settings{Model: model, Effort: effort})
	return cluster, provider, err
}

func (a *app) subagentRunner() (*subagent.Runner, error) {
	runner := subagent.New(a.paths.socket())
	cluster, provider, err := a.kubernetes(context.Background())
	if err != nil {
		return nil, err
	}
	runner.Kubernetes, runner.Inference = cluster, provider
	return runner, nil
}

func (a *app) kube(ctx context.Context, args []string) error {
	if len(args) == 0 {
		return errors.New("use ev kube list or ev kube delete CHILD_ID")
	}
	rest, err := a.parse("kube", args[1:], nil, nil)
	if err != nil {
		return err
	}
	cluster, _, err := a.kubernetes(ctx)
	if err != nil {
		return err
	}
	if cluster == nil {
		return errors.New(
			"configure kubernetes in EV_HOME/settings.json first; see docs/kubernetes.md",
		)
	}
	return a.runKubeCommand(ctx, cluster, args[0], rest)
}

func (a *app) runKubeCommand(
	ctx context.Context,
	cluster *kube.Cluster,
	command string,
	rest []string,
) error {
	switch {
	case command == "list" && len(rest) == 0:
		text, err := cluster.List(ctx)
		if err != nil {
			return err
		}
		_, err = fmt.Fprint(a.io.Out, text)
		return err
	case command == "delete" && len(rest) == 1:
		if err := cluster.Delete(ctx, rest[0]); err != nil {
			return err
		}
		_, err := fmt.Fprintln(a.io.Out, "deleted worker, token, and workspace for "+rest[0])
		return err
	default:
		return errors.New(
			"use ev kube list or ev kube delete CHILD_ID (permanently deletes its workspace)",
		)
	}
}
