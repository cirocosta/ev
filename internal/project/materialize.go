package project

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

const (
	materialization = "git-copy-v1"
	recipePolicy    = "sha1;full-ancestry;raw-blobs;no-conversions;no-gitlinks;private-admin;v1"
)

// RecipeKey fixes source and content semantics, not copy acceleration or aliases.
func RecipeKey(w *event.WorkspaceIntent, commit string) string {
	h := sha256.New()
	for _, v := range []string{materialization, "git", w.Endpoint, commit, "sha1", recipePolicy} {
		_, _ = fmt.Fprintf(h, "%d:%s", len(v), v)
	}
	return hex.EncodeToString(h.Sum(nil))
}

type volumeOwner struct {
	Kind        string `json:"kind"`
	ID          string `json:"id,omitempty"`
	Request     string `json:"request,omitempty"`
	Endpoint    string `json:"endpoint"`
	Commit      string `json:"commit"`
	Recipe      string `json:"recipe"`
	Stage       string `json:"stage"`
	Destination string `json:"destination"`
	Digest      string `json:"digest,omitempty"`
}

func (p *Provisioner) owner(w *event.WorkspaceIntent, commit, key, kind string) volumeOwner {
	name := kind + "-" + key
	dest := filepath.Join(p.root, "seeds", key)
	o := volumeOwner{Kind: kind, Endpoint: w.Endpoint, Commit: commit, Recipe: key}
	if kind == "workspace" {
		name = kind + "-" + w.ID
		dest = w.Path
		o.ID = w.ID
		o.Request = w.RequestHash
	}
	o.Stage = filepath.Join(p.root, "staging", name)
	o.Destination = dest
	return o
}
func ownerEqual(a, b volumeOwner) bool { a.Digest = ""; b.Digest = ""; return a == b }
func markerPath(o volumeOwner, path string) string {
	if o.Kind == "seed" {
		return filepath.Join(path, "owner.json")
	}
	return filepath.Join(path, ".git", "ev-owner.json")
}

func recordRead(path string) (volumeOwner, error) {
	var o volumeOwner
	d, err := openDirectory(filepath.Dir(path))
	if err != nil {
		return o, err
	}
	defer d.close()
	f, err := openRegularAt(d, filepath.Base(path), syscall.O_RDONLY, 0)
	if err != nil {
		return o, err
	}
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil {
		return o, err
	}
	if info.Size() > 65536 {
		return o, errors.New("ownership record exceeds limit")
	}
	dec := json.NewDecoder(io.LimitReader(f, 65537))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&o); err != nil {
		return o, err
	}
	var extra any
	if dec.Decode(&extra) != io.EOF {
		return o, errors.New("invalid ownership record tail")
	}
	return o, nil
}

func recordWrite(path string, o volumeOwner) error {
	data, err := json.Marshal(o)
	if err != nil {
		return err
	}
	d, err := openDirectory(filepath.Dir(path))
	if err != nil {
		return err
	}
	defer d.close()
	f, err := openRegularAt(
		d,
		filepath.Base(path),
		syscall.O_WRONLY|syscall.O_CREAT|syscall.O_EXCL,
		0o600,
	)
	if err != nil {
		return err
	}
	_, writeErr := f.Write(data)
	err = errors.Join(writeErr, f.Sync(), f.Close())
	if err != nil {
		return err
	}
	return syscall.Fsync(d.fd)
}

func (p *Provisioner) claim(o volumeOwner) error {
	path := filepath.Join(p.root, "owners", filepath.Base(o.Stage)+".json")
	if prior, err := recordRead(path); err == nil {
		if !ownerEqual(prior, o) {
			return errors.New("volume claim conflicts; inspect manually")
		}
		return syncTree(context.Background(), filepath.Join(p.root, "owners"))
	} else if !os.IsNotExist(err) {
		return err
	}
	if err := recordWrite(path, o); err != nil {
		return err
	}
	return p.barrier("claim")
}

func (p *Provisioner) materialize(
	ctx context.Context,
	w *event.WorkspaceIntent,
	commit, key string,
) error {
	unlock, err := p.lock(ctx, "seed-"+key)
	if err != nil {
		return err
	}
	defer unlock()
	seed := p.owner(w, commit, key, "seed")
	if err := p.ensureSeed(ctx, w, seed); err != nil {
		return err
	}
	workspace := p.owner(w, commit, key, "workspace")
	if err := p.claim(workspace); err != nil {
		return err
	}
	if err := p.stageWorkspace(ctx, w, workspace, seed); err != nil {
		return err
	}
	if err := p.publishStage(ctx, workspace); err != nil {
		return err
	}
	return p.Verify(ctx, w, key)
}

func (p *Provisioner) stageWorkspace(
	ctx context.Context,
	w *event.WorkspaceIntent,
	workspace, seed volumeOwner,
) error {
	fresh, err := p.beginStage(workspace)
	if err != nil || !fresh {
		return err
	}
	if _, err := p.copyTree(
		ctx,
		filepath.Join(seed.Destination, "tree"),
		workspace.Stage,
	); err != nil {
		return err
	}
	if err := configureWorkspace(ctx, workspace.Stage, w, workspace.Commit); err != nil {
		return err
	}
	return finishStage(ctx, workspace, workspace.Stage)
}

func (p *Provisioner) beginStage(o volumeOwner) (bool, error) {
	if err := os.Mkdir(o.Stage, 0o700); err != nil {
		if !os.IsExist(err) {
			return false, err
		}
		// callers hold the stage's lock, so a stage with no completion
		// record is what an interrupted build left: set it aside, never
		// delete it, and build again.
		if _, err := recordRead(markerPath(o, o.Stage)); err == nil {
			return false, nil
		}
		if err := p.setAside(o.Stage); err != nil {
			return false, err
		}
		if err := os.Mkdir(o.Stage, 0o700); err != nil {
			return false, err
		}
	}
	if err := syncDirectory(filepath.Dir(o.Stage)); err != nil {
		return false, err
	}
	return true, p.barrier(o.Kind + "-mkdir")
}

// setAside moves an abandoned stage out of the way, under staging/, so a
// new build can start; nothing is deleted.
func (p *Provisioner) setAside(stage string) error {
	aside := filepath.Join(
		p.root, "staging",
		"abandoned-"+filepath.Base(stage)+"-"+strconv.FormatInt(time.Now().UnixNano(), 36),
	)
	if err := os.Rename(stage, aside); err != nil {
		return fmt.Errorf("set aside an interrupted volume stage: %w", err)
	}
	return syncDirectory(filepath.Dir(stage))
}

func (p *Provisioner) ensureSeed(
	ctx context.Context,
	w *event.WorkspaceIntent,
	o volumeOwner,
) error {
	if err := p.claim(o); err != nil {
		return err
	}
	if _, err := os.Lstat(o.Destination); err == nil {
		if err := validateStage(ctx, o, o.Destination); err != nil {
			return err
		}
		return p.syncPublished(ctx, o.Destination)
	} else if !os.IsNotExist(err) {
		return err
	}
	fresh, err := p.beginStage(o)
	if err != nil {
		return err
	}
	if fresh {
		if err := p.buildSeed(ctx, w, o); err != nil {
			return err
		}
	}
	return p.publishStage(ctx, o)
}

func (p *Provisioner) buildSeed(
	ctx context.Context,
	w *event.WorkspaceIntent,
	o volumeOwner,
) error {
	tree := filepath.Join(o.Stage, "tree")
	if _, err := fixedGit(
		ctx,
		"",
		"init",
		"--object-format=sha1",
		"--template=",
		"-b",
		"ev-seed",
		tree,
	); err != nil {
		return err
	}
	unlock, err := p.lock(ctx, w.EndpointHash)
	if err != nil {
		return err
	}
	cache := filepath.Join(p.root, "repositories", w.EndpointHash+".git")
	err = transferHistory(ctx, cache, tree, o.Commit)
	unlock()
	if err != nil {
		return err
	}
	if _, err := fixedGit(
		ctx,
		tree,
		"fsck",
		"--full",
		"--strict",
		"--no-reflogs",
		o.Commit,
	); err != nil {
		return errors.New("selected Git history is invalid or incomplete")
	}
	if err := writeConfig(tree, w.Endpoint); err != nil {
		return err
	}
	if _, err := fixedGit(ctx, tree, "update-ref", "refs/heads/ev-seed", o.Commit); err != nil {
		return err
	}
	if _, err := fixedGit(ctx, tree, "read-tree", o.Commit); err != nil {
		return err
	}
	if err := validatePolicy(ctx, tree, o.Commit); err != nil {
		return err
	}
	if _, err := fixedGit(ctx, tree, "checkout-index", "--all"); err != nil {
		return err
	}
	if err := pristineGit(ctx, tree, o.Commit); err != nil {
		return err
	}
	return finishStage(ctx, o, o.Stage)
}

func configureWorkspace(
	ctx context.Context,
	path string,
	w *event.WorkspaceIntent,
	commit string,
) error {
	if _, err := fixedGit(ctx, path, "update-ref", "refs/heads/"+w.Branch, commit); err != nil {
		return err
	}
	if _, err := fixedGit(ctx, path, "symbolic-ref", "HEAD", "refs/heads/"+w.Branch); err != nil {
		return err
	}
	if _, err := fixedGit(ctx, path, "update-ref", "-d", "refs/heads/ev-seed"); err != nil {
		return err
	}
	// agents rebase on and diff against origin/<base> as in any clone.
	base := "refs/remotes/origin/" + strings.TrimPrefix(w.BaseRef, "refs/heads/")
	if _, err := fixedGit(ctx, path, "update-ref", base, commit); err != nil {
		return err
	}
	return writeConfig(path, w.Endpoint)
}

// writeConfig gives the workspace the configuration of an ordinary
// clone: a fetch refspec, reflogs, the repository's own hooks, and the
// case sensitivity of its filesystem.
func writeConfig(path, endpoint string) error {
	// endpoint validation excludes controls; escape the two Git quote metacharacters.
	url := "\"" + strings.NewReplacer("\\", "\\\\", "\"", "\\\"").Replace(endpoint) + "\""
	ignorecase, err := caseInsensitive(filepath.Join(path, ".git"))
	if err != nil {
		return err
	}
	config := "[core]\n repositoryformatversion = 0\n filemode = true\n bare = false\n logallrefupdates = true\n symlinks = true\n ignorecase = " + strconv.FormatBool(
		ignorecase,
	) + "\n autocrlf = false\n attributesfile = /dev/null\n fsmonitor = false\n[gc]\n auto = 0\n[maintenance]\n auto = false\n[remote \"origin\"]\n url = " + url + "\n fetch = +refs/heads/*:refs/remotes/origin/*\n"
	return os.WriteFile(filepath.Join(path, ".git", "config"), []byte(config), 0o600)
}

// caseInsensitive says whether dir's filesystem folds case, as git init
// probes it.
func caseInsensitive(dir string) (bool, error) {
	probe := filepath.Join(dir, "CaseProbe")
	if err := os.WriteFile(probe, nil, 0o600); err != nil {
		return false, err
	}
	defer func() { _ = os.Remove(probe) }()
	_, err := os.Lstat(filepath.Join(dir, "caseprobe"))
	return err == nil, nil
}

func finishStage(ctx context.Context, o volumeOwner, path string) error {
	tree := path
	if o.Kind == "seed" {
		tree = filepath.Join(path, "tree")
	}
	digest, err := treeDigest(ctx, tree)
	if err != nil {
		return err
	}
	o.Digest = digest
	return recordWrite(markerPath(o, path), o)
}

func validateStage(ctx context.Context, o volumeOwner, path string) error {
	actual, err := recordRead(markerPath(o, path))
	if err != nil {
		return errors.New("incomplete volume stage; inspect manually")
	}
	if !ownerEqual(actual, o) || actual.Digest == "" {
		return errors.New("volume completion record conflicts")
	}
	tree := path
	if o.Kind == "seed" {
		tree = filepath.Join(path, "tree")
	}
	if err := safeAdmin(ctx, filepath.Join(tree, ".git")); err != nil {
		return err
	}
	digest, err := treeDigest(ctx, tree)
	if err != nil {
		return err
	}
	if digest != actual.Digest {
		return errors.New("volume stage content changed; inspect manually")
	}
	if err := pristineGit(ctx, tree, o.Commit); err != nil {
		return err
	}
	return syncTree(ctx, path)
}

func (p *Provisioner) publishStage(ctx context.Context, o volumeOwner) error {
	if err := p.barrier(o.Kind + "-marker"); err != nil {
		return err
	}
	if err := validateStage(ctx, o, o.Stage); err != nil {
		return err
	}
	if err := p.barrier(o.Kind + "-sync"); err != nil {
		return err
	}
	if err := publishDirectory(o.Stage, o.Destination); err != nil {
		return err
	}
	if err := p.barrier(o.Kind + "-rename"); err != nil {
		return err
	}
	if err := syncDirectory(filepath.Dir(o.Stage)); err != nil {
		return err
	}
	return syncDirectory(filepath.Dir(o.Destination))
}

func verifyPublished(ctx context.Context, w *event.WorkspaceIntent, recipe string) error {
	if err := plainDirectory(w.Path); err != nil {
		return err
	}
	if err := safeAdmin(ctx, filepath.Join(w.Path, ".git")); err != nil {
		return err
	}
	o, err := recordRead(filepath.Join(w.Path, ".git", "ev-owner.json"))
	if err != nil {
		return err
	}
	if o.Kind != "workspace" || o.ID != w.ID || o.Request != w.RequestHash ||
		o.Endpoint != w.Endpoint ||
		o.Destination != w.Path ||
		o.Stage != filepath.Join(
			filepath.Dir(filepath.Dir(w.Path)),
			"staging",
			"workspace-"+w.ID,
		) ||
		o.Recipe != RecipeKey(w, o.Commit) || o.Recipe != recipe ||
		o.Digest == "" {
		return errors.New("workspace ownership changed; inspect manually")
	}
	common, err := fixedGit(ctx, w.Path, "rev-parse", "--path-format=absolute", "--git-common-dir")
	if err != nil || strings.TrimSpace(common) != filepath.Join(w.Path, ".git") {
		return errors.New("workspace Git administration is not independent")
	}
	return nil
}

func pristineGit(ctx context.Context, path, commit string) error {
	head, err := fixedGit(ctx, path, "rev-parse", "HEAD")
	if err != nil || strings.TrimSpace(head) != commit {
		return errors.New("stage HEAD differs from pinned source")
	}
	if _, err := fixedGit(ctx, path, "fsck", "--full", "--no-reflogs"); err != nil {
		return errors.New("volume history is incomplete")
	}
	return nil
}

func treeDigest(ctx context.Context, path string) (string, error) {
	h := sha256.New()
	d, err := openDirectory(path)
	if err != nil {
		return "", err
	}
	defer d.close()
	b := &copyBudget{}
	err = digestContents(ctx, d, h, "", b, 0)
	return hex.EncodeToString(h.Sum(nil)), err
}

func digestContents(
	ctx context.Context,
	d *unixDir,
	h io.Writer,
	prefix string,
	b *copyBudget,
	depth int,
) error {
	if depth > 256 {
		return errors.New("volume depth exceeds limit")
	}
	entries, err := d.entries()
	if err != nil {
		return err
	}
	sort.Slice(entries, func(i, j int) bool { return entries[i].Name() < entries[j].Name() })
	for _, e := range entries {
		if err := ctx.Err(); err != nil {
			return err
		}
		b.entries++
		if b.entries > 1000000 {
			return errors.New("volume entry limit exceeded")
		}
		name := filepath.Join(prefix, e.Name())

		if err := digestEntry(ctx, d, h, e.Name(), name, b, depth); err != nil {
			return err
		}
	}
	return nil
}

func digestEntry(
	ctx context.Context,
	d *unixDir,
	h io.Writer,
	base, name string,
	b *copyBudget,
	depth int,
) error {
	if name == ".git/ev-owner.json" {
		return nil
	}
	info, err := d.info(base)
	if err != nil {
		return err
	}
	_, _ = fmt.Fprintf(h, "%d:%s:%o:", len(name), name, info.Mode())
	if info.IsDir() {
		child, err := d.child(base)
		if err != nil {
			return err
		}
		defer child.close()
		return digestContents(ctx, child, h, name, b, depth+1)
	}
	if info.Mode()&os.ModeSymlink != 0 {
		text, err := readSymlink(d, base)
		if err != nil {
			return err
		}
		_, _ = fmt.Fprintf(h, "%d:%s", len(text), text)
		return nil
	}
	return digestRegular(ctx, d, h, base, info, b)
}

func digestRegular(
	ctx context.Context,
	d *unixDir,
	h io.Writer,
	base string,
	info entryInfo,
	b *copyBudget,
) error {
	if !info.Mode().IsRegular() {
		return errors.New("unsupported volume entry")
	}
	b.bytes += info.Size()
	if b.bytes > 20<<30 {
		return errors.New("volume byte limit exceeded")
	}
	f, err := openRegularAt(d, base, syscall.O_RDONLY, 0)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	_, _ = fmt.Fprintf(h, "%d:", info.Size())
	return copyBytes(ctx, h, f)
}

func fixedEnvironment() []string {
	return append(
		gitEnvironment(),
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_CONFIG_GLOBAL=/dev/null",
		"GIT_ATTR_NOSYSTEM=1",
		"GIT_NO_REPLACE_OBJECTS=1",
		"GIT_OPTIONAL_LOCKS=0",
	)
}

func fixedArgs(args ...string) []string {
	return append(
		[]string{
			"-c",
			"core.hooksPath=/dev/null",
			"-c",
			"core.fsmonitor=false",
			"-c",
			"core.attributesFile=/dev/null",
			"-c",
			"core.autocrlf=false",
			"-c",
			"core.symlinks=true",
			"-c",
			"core.filemode=true",
			"-c",
			"core.ignorecase=false",
			"-c",
			"gc.auto=0",
			"-c",
			"maintenance.auto=false",
		},
		args...)
}

func fixedGit(ctx context.Context, dir string, args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	return runGit(ctx, dir, fixedEnvironment(), fixedArgs(args...))
}

func fixedCommand(ctx context.Context, dir string, args ...string) *exec.Cmd {
	cmd := exec.CommandContext(ctx, "git", fixedArgs(args...)...)
	cmd.Dir = dir
	cmd.Env = fixedEnvironment()
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Cancel = func() error { return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	cmd.WaitDelay = time.Second
	return cmd
}

func transferHistory(ctx context.Context, cache, tree, commit string) error {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	if err := safeAdmin(ctx, cache); err != nil {
		return err
	}
	producer := fixedCommand(ctx, cache, "pack-objects", "--stdout", "--revs")
	consumer := fixedCommand(ctx, tree, "index-pack", "--stdin")
	producer.Stdin = strings.NewReader(commit + "\n")
	read, write, err := os.Pipe()
	if err != nil {
		return err
	}
	defer func() { _ = read.Close(); _ = write.Close() }()
	producer.Stdout = write
	consumer.Stdin = read
	var out boundedOutput
	consumer.Stdout = &out
	if err := consumer.Start(); err != nil {
		return err
	}
	_ = read.Close()
	if err := producer.Start(); err != nil {
		cancel()
		_ = consumer.Wait()
		return err
	}
	_ = write.Close()
	a := producer.Wait()
	if a != nil {
		cancel()
	}
	b := consumer.Wait()
	return errors.Join(a, b)
}

func validatePolicy(ctx context.Context, path, commit string) error {
	cmd := fixedCommand(ctx, path, "ls-tree", "-rlz", commit)
	pipe, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	if err := cmd.Start(); err != nil {
		return err
	}
	scan := bufio.NewScanner(pipe)
	scan.Buffer(make([]byte, 4096), 1<<20)
	scan.Split(splitNUL)
	seen := map[string]string{}
	var total int64
	var policyErr error
	for scan.Scan() {
		if err := checkTreeEntry(ctx, path, scan.Text(), seen, &total); err != nil {
			policyErr = err
			break
		}
	}
	policyErr = errors.Join(policyErr, scan.Err())
	if policyErr != nil {
		_ = cmd.Cancel()
	}
	return errors.Join(policyErr, cmd.Wait())
}

func checkTreeEntry(
	ctx context.Context,
	path, entry string,
	seen map[string]string,
	total *int64,
) error {
	header, name, ok := strings.Cut(entry, "\t")
	if !ok {
		return errors.New("invalid Git tree")
	}
	if err := validateTreePath(name, seen); err != nil {
		return err
	}
	fields := strings.Fields(header)
	if len(fields) != 4 {
		return errors.New("invalid Git tree entry")
	}
	if err := checkTreeSize(fields[3], total); err != nil {
		return err
	}
	if strings.HasPrefix(header, "160000 ") || filepath.Base(name) == ".lfsconfig" {
		return errors.New("submodules and LFS materialization are unsupported")
	}
	if filepath.Base(name) != ".gitattributes" {
		return nil
	}
	attrs, err := fixedGit(ctx, path, "cat-file", "blob", fields[2])
	if err != nil {
		return err
	}
	return validateAttributes(attrs)
}

func checkTreeSize(text string, total *int64) error {
	if text == "-" {
		return nil
	}
	size, err := strconv.ParseInt(text, 10, 64)
	if err != nil || size < 0 || size > 20<<30 {
		return errors.New("git tree file exceeds limit")
	}
	*total += size
	if *total > 20<<30 {
		return errors.New("git checkout exceeds byte limit")
	}
	return nil
}

func splitNUL(data []byte, atEOF bool) (int, []byte, error) {
	if i := bytes.IndexByte(data, 0); i >= 0 {
		return i + 1, data[:i], nil
	}
	if atEOF && len(data) > 0 {
		return 0, nil, errors.New("unterminated Git tree entry")
	}
	return 0, nil, nil
}

func validateTreePath(name string, seen map[string]string) error {
	if !filepath.IsLocal(name) || len(name) > 4096 || len(seen) > 1000000 {
		return errors.New("unsupported Git tree path")
	}
	parts := strings.Split(name, "/")
	if len(parts) > 256 {
		return errors.New("git tree depth exceeds limit")
	}
	for i, part := range parts {
		if strings.EqualFold(strings.TrimRight(part, " ."), ".git") {
			return errors.New("git tree contains administration alias")
		}
		prefix := strings.Join(parts[:i+1], "/")
		key := strings.ToLower(prefix)
		if prior, ok := seen[key]; ok && prior != prefix {
			return errors.New("case-conflicting Git tree path")
		}
		seen[key] = prefix
	}
	return nil
}

func validateAttributes(attrs string) error {
	for _, line := range strings.Split(attrs, "\n") {
		fields, err := attributeFields(line)
		if err != nil {
			return err
		}
		// macro definitions use the same attribute syntax as ordinary patterns.
		// checking every definition also rejects conversions hidden behind macros.
		for _, token := range fields {
			if conversionAttribute(token) {
				return errors.New(
					"git attribute conversions are unsupported; use raw-blob attributes",
				)
			}
		}
	}
	return nil
}

func attributeFields(line string) ([]string, error) {
	line = strings.TrimSpace(line)
	if line == "" || strings.HasPrefix(line, "#") {
		return nil, nil
	}
	if line[0] != '"' {
		fields := strings.Fields(line)
		return fields[1:], nil
	}
	return quotedAttributeFields(line)
}

// quotedAttributeFields skips a C-quoted pattern before reading attributes.
func quotedAttributeFields(line string) ([]string, error) {
	end := quotedPatternEnd(line)
	if end < 0 {
		return nil, errors.New("unterminated Git attribute pattern")
	}
	if _, err := strconv.Unquote(line[:end+1]); err != nil {
		return nil, err
	}
	suffix := line[end+1:]
	if suffix != "" && suffix[0] != ' ' && suffix[0] != '\t' {
		return nil, errors.New("invalid quoted Git attribute pattern")
	}
	return strings.Fields(suffix), nil
}

func quotedPatternEnd(line string) int {
	for i := 1; i < len(line); i++ {
		switch line[i] {
		case '\\':
			i++
		case '"':
			return i
		}
	}
	return -1
}

func conversionAttribute(token string) bool {
	if strings.HasPrefix(token, "-") || strings.HasPrefix(token, "!") {
		return false
	}
	key, _, _ := strings.Cut(token, "=")
	return key == "text" || key == "eol" || key == "working-tree-encoding" || key == "ident" ||
		key == "crlf" ||
		token == "filter=lfs"
}
