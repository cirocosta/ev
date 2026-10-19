package skill

import (
	"cmp"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"go.yaml.in/yaml/v3"
)

// Discover scans native and compatible roots. Bad files become warnings;
// valid skills remain available. Duplicate names retain their exact locations.
func Discover(cwd, home, config string) ([]Skill, []string) {
	return discoverPaths(roots(cwd, home, config), "")
}

func discoverPaths(paths []string, boundary string) ([]Skill, []string) {
	var catalog []Skill
	var warnings []string
	seen := make(map[string]bool)
	for _, root := range paths {
		found, problems := discoverBoundedRoot(root, boundary)
		warnings = append(warnings, problems...)
		for _, skill := range found {
			if !seen[skill.Path] {
				seen[skill.Path] = true
				catalog = append(catalog, skill)
			}
		}
	}
	slices.SortFunc(catalog, func(a, b Skill) int {
		return cmp.Or(strings.Compare(a.Name, b.Name), strings.Compare(a.Path, b.Path))
	})
	return catalog, warnings
}

func roots(cwd, home, config string) []string {
	if resolved, err := filepath.EvalSymlinks(cwd); err == nil {
		cwd = resolved
	}
	if resolved, err := filepath.EvalSymlinks(home); err == nil {
		home = resolved
	}
	var paths []string
	if config != "" {
		paths = append(paths, filepath.Join(config, "skills"))
	}
	for dir := cwd; dir != home; dir = filepath.Dir(dir) {
		for _, relative := range []string{
			".ev/skills", ".gx/skills", ".agents/skills", ".codex/skills",
			".claude/skills", ".opencode/skills", ".claw/skills", ".fx/skills", "skills",
		} {
			paths = append(paths, filepath.Join(dir, relative))
		}
		if filepath.Dir(dir) == dir {
			break
		}
	}
	return paths
}

func discoverBoundedRoot(root, boundary string) ([]Skill, []string) {
	canonical, err := filepath.EvalSymlinks(root)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, []string{err.Error()}
	}
	if !contained(boundary, canonical) {
		return nil, []string{"repository skill escapes the workspace; remove the symlink"}
	}
	return walkRoot(canonical, boundary)
}

func walkRoot(canonical, boundary string) ([]Skill, []string) {
	var catalog []Skill
	var warnings []string
	err := filepath.WalkDir(canonical, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			warnings = append(warnings, walkErr.Error())
			return nil
		}
		if entry.IsDir() {
			return walkDirectory(canonical, path, entry.Name())
		}
		if entry.Name() != "SKILL.md" {
			return nil
		}
		skill, err := boundedMetadata(path, boundary)
		if err != nil {
			warnings = append(warnings, fmt.Sprintf("%s: %v", path, err))
			return nil
		}
		catalog = append(catalog, skill)
		return nil
	})
	if err != nil {
		warnings = append(warnings, err.Error())
	}
	return catalog, warnings
}

func boundedMetadata(path, boundary string) (Skill, error) {
	canonical, err := filepath.EvalSymlinks(path)
	if err != nil {
		return Skill{}, err
	}
	if !contained(boundary, canonical) {
		return Skill{}, errors.New("repository skill escapes the workspace; remove the symlink")
	}
	return metadata(path)
}

func walkDirectory(root, path, name string) error {
	relative, err := filepath.Rel(root, path)
	if err != nil {
		return err
	}
	if strings.Count(relative, string(filepath.Separator)) >= 4 || name == ".git" ||
		name == "node_modules" {
		return filepath.SkipDir
	}
	return nil
}

func metadata(path string) (Skill, error) {
	canonical, err := filepath.EvalSymlinks(path)
	if err != nil {
		return Skill{}, err
	}
	skill := Skill{Name: filepath.Base(filepath.Dir(path)), Path: canonical}
	text, err := readResource(skill, "")
	if err != nil {
		return Skill{}, err
	}
	text = strings.ReplaceAll(text, "\r\n", "\n")
	if !strings.HasPrefix(text, "---\n") {
		return skill, nil
	}
	header, err := parseHeader(text)
	if err != nil {
		return Skill{}, err
	}
	if header.Name != "" {
		skill.Name = header.Name
	}
	skill.Description = strings.TrimSpace(header.Description)
	return skill, nil
}

type header struct {
	Name        string `yaml:"name"`
	Description string `yaml:"description"`
}

func parseHeader(text string) (header, error) {
	lines := strings.Split(strings.TrimPrefix(text, "---\n"), "\n")
	end := slices.Index(lines, "---")
	if end < 0 {
		return header{}, errors.New("unterminated YAML header; add a closing --- line")
	}
	var h header
	err := yaml.Unmarshal([]byte(strings.Join(lines[:end], "\n")), &h)
	return h, err
}

// DiscoverManaged reads only explicitly global skills and repository-root skills.
// Repository symlinks are checked before opening metadata, not after discovery.
func DiscoverManaged(workspace, config string) ([]Skill, []string) {
	canonical, err := filepath.EvalSymlinks(workspace)
	if err != nil {
		return nil, []string{"cannot resolve workspace for skill discovery"}
	}
	paths := roots(canonical, canonical, config)
	global, warnings := discoverPaths(paths, "")
	local, problems := discoverPaths(roots(canonical, filepath.Dir(canonical), ""), canonical)
	warnings = append(warnings, problems...)
	catalog := append(global, local...)
	slices.SortFunc(catalog, func(a, b Skill) int {
		return cmp.Or(strings.Compare(a.Name, b.Name), strings.Compare(a.Path, b.Path))
	})
	return slices.CompactFunc(catalog, func(a, b Skill) bool { return a.Path == b.Path }), warnings
}

func contained(boundary, path string) bool {
	if boundary == "" {
		return true
	}
	relative, err := filepath.Rel(boundary, path)
	return err == nil && filepath.IsLocal(relative)
}
