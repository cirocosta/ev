// Command check-modules verifies that the clients build without the server.
package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

const (
	rootModule = "github.com/cirocosta/ev"
	sdkModule  = rootModule + "/sdk/go"
	cliModule  = rootModule + "/cli"
)

type manifest struct {
	Module  struct{ Path string }
	Go      string
	Require []struct{ Path string }
	Replace []json.RawMessage
}

type listedPackage struct {
	ImportPath string
	Module     *struct{ Path string }
}

func main() {
	if err := check(); err != nil {
		fmt.Fprintln(os.Stderr, "check-modules:", err)
		os.Exit(1)
	}
}

func check() error {
	root, err := os.Getwd()
	if err != nil {
		return err
	}
	sdk, err := readManifest(filepath.Join(root, "sdk/go"))
	if err != nil {
		return err
	}
	if err := validateManifest(sdk, sdkModule); err != nil {
		return err
	}
	if err := checkClient(
		filepath.Join(root, "sdk/go"),
		sdkModule,
		[]string{sdkModule},
	); err != nil {
		return err
	}
	cliDir := filepath.Join(root, "cli")
	cli, err := readManifest(cliDir)
	if err != nil {
		return err
	}
	if err := validateManifest(cli, cliModule); err != nil {
		return err
	}
	if err := checkClient(cliDir, cliModule, []string{cliModule, sdkModule}); err != nil {
		return err
	}
	if err := checkConsumer(root, sdk.Go); err != nil {
		return err
	}
	_, err = runGo(
		root,
		"build",
		"-mod=readonly",
		"-o",
		filepath.Join(root, ".agi.local/module-check-ev"),
		"./cmd/ev",
	)
	return err
}

func readManifest(dir string) (manifest, error) {
	var m manifest
	data, err := runGo(dir, "mod", "edit", "-json")
	if err == nil {
		err = json.Unmarshal(data, &m)
	}
	return m, err
}

func validateManifest(m manifest, expected string) error {
	if m.Module.Path != expected {
		return fmt.Errorf("module path %q, expected %q", m.Module.Path, expected)
	}
	if expected == sdkModule && len(m.Replace) != 0 {
		return errors.New("the SDK module must not contain replace directives")
	}
	for _, dependency := range m.Require {
		if dependency.Path == rootModule {
			return fmt.Errorf("%s must not require the root server module", expected)
		}
	}
	return nil
}

func checkClient(dir, name string, allowed []string) error {
	data, err := runGo(dir, "list", "-mod=readonly", "-deps", "-test", "-json", "./...")
	if err != nil {
		return err
	}
	decoder := json.NewDecoder(bytes.NewReader(data))
	for {
		var p listedPackage
		if err := decoder.Decode(&p); err != nil {
			if errors.Is(err, io.EOF) {
				break
			}
			return err
		}
		if forbiddenDependency(p, allowed) {
			return fmt.Errorf(
				"%s imports server implementation %s (including test dependencies)",
				name,
				p.ImportPath,
			)
		}
	}
	_, err = runGo(dir, "build", "-mod=readonly", "./...")
	return err
}

func forbiddenDependency(p listedPackage, allowed []string) bool {
	path := strings.SplitN(p.ImportPath, " ", 2)[0]
	if p.Module != nil {
		// go list gives test binaries and external test packages synthetic paths.
		path = p.Module.Path
	}
	if !within(path, rootModule) {
		return false
	}
	for _, prefix := range allowed {
		if path == prefix || (p.Module == nil && within(path, prefix)) {
			return false
		}
	}
	return true
}

func within(path, prefix string) bool {
	return path == prefix || strings.HasPrefix(path, prefix+"/")
}

func checkConsumer(root, version string) error {
	scratch := filepath.Join(root, ".agi.local")
	if err := os.MkdirAll(scratch, 0o700); err != nil {
		return err
	}
	dir, err := os.MkdirTemp(scratch, "module-consumer-")
	if err != nil {
		return err
	}
	defer func() { _ = os.RemoveAll(dir) }()
	mod := fmt.Sprintf(
		"module ev-external-consumer\n\ngo %s\n\nrequire %s v0.0.0\n\nreplace %s => %q\n",
		version,
		sdkModule,
		sdkModule,
		filepath.Join(root, "sdk/go"),
	)
	if err := os.WriteFile(filepath.Join(dir, "go.mod"), []byte(mod), 0o600); err != nil {
		return err
	}
	if err := os.WriteFile(
		filepath.Join(dir, "main.go"),
		[]byte(consumerSource),
		0o600,
	); err != nil {
		return err
	}
	_, err = runGo(dir, "build", "-mod=readonly", "-o", filepath.Join(dir, "consumer"), ".")
	return err
}

func runGo(dir string, args ...string) ([]byte, error) {
	cmd := exec.Command("go", args...)
	cmd.Dir = dir
	cmd.Env = standaloneEnv(os.Environ())
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	data, err := cmd.Output()
	if err != nil {
		return nil, fmt.Errorf(
			"%s: go %s: %w\n%s",
			dir,
			strings.Join(args, " "),
			err,
			stderr.String(),
		)
	}
	return data, nil
}

func standaloneEnv(env []string) []string {
	result := make([]string, 0, len(env)+1)
	for _, entry := range env {
		if !strings.HasPrefix(entry, "GOWORK=") {
			result = append(result, entry)
		}
	}
	return append(result, "GOWORK=off")
}

const consumerSource = `package main

import (
    "context"

    evclient "github.com/cirocosta/ev/sdk/go"
    "github.com/cirocosta/ev/sdk/go/api"
    "github.com/cirocosta/ev/sdk/go/event"
    "github.com/cirocosta/ev/sdk/go/message"
    "github.com/cirocosta/ev/sdk/go/skill"
)

func main() {}

func consume(ctx context.Context) {
    c := evclient.Socket("/tmp/ev-unused.sock", "external")
    var _ api.Info
    var _ api.SessionReply
    _, _ = c.QuerySession(ctx, api.SessionQuery{Action: "identify"})
    var _ event.State
    var _ message.Message
    var _ skill.Skill
    _, _ = c.Info(ctx)
    _ = c.Follow(ctx, evclient.FollowOptions{Session: "example"}, func(event.Event) error { return nil })
}
`
