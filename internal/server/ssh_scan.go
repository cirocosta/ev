package server

import (
	"bufio"
	"io"
	"os"
	"path/filepath"
	"strings"
	"syscall"
)

type sshAliasEntry struct {
	Host   string `json:"host"`
	Source string `json:"source"`
}
type sshAliases struct {
	Aliases  []sshAliasEntry `json:"aliases"`
	Warnings []string        `json:"warnings"`
}
type sshScanner struct {
	result sshAliases
	home   string
	files  map[string]bool
	hosts  map[string]bool
	bytes  int64
}

func scanSSHAliases(paths []string, home string) sshAliases {
	s := sshScanner{
		result: sshAliases{
			Aliases: []sshAliasEntry{},
			Warnings: []string{
				"Aliases are local config suggestions; conditional rules are not evaluated.",
			},
		},
		home:  home,
		files: map[string]bool{},
		hosts: map[string]bool{},
	}
	for _, p := range paths {
		s.file(p, 0)
	}
	return s.result
}

func (s *sshScanner) file(path string, depth int) {
	path = filepath.Clean(path)
	if s.files[path] {
		return
	}
	if depth > 8 || len(s.files) >= 64 || s.bytes >= 2<<20 {
		s.result.Warnings = append(s.result.Warnings, "SSH config scan limit reached")
		return
	}
	s.files[path] = true
	info, err := os.Stat(path)
	if err != nil {
		return
	}
	if !info.Mode().IsRegular() {
		s.result.Warnings = append(s.result.Warnings, "Skipped non-regular SSH config: "+path)
		return
	}
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NONBLOCK, 0)
	if err != nil {
		return
	}
	defer func() { _ = f.Close() }()
	// recheck the opened descriptor before reading, including files replaced during traversal.
	info, err = f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		return
	}
	s.read(path, f, depth)
}

func (s *sshScanner) read(path string, f *os.File, depth int) {
	scanner := bufio.NewScanner(io.LimitReader(f, (2<<20)-s.bytes))
	scanner.Buffer(make([]byte, 4096), 16384)
	for scanner.Scan() && s.bytes < 2<<20 {
		line := scanner.Text()
		s.bytes += int64(len(line) + 1)
		s.line(path, line, depth)
	}
	if scanner.Err() != nil {
		s.result.Warnings = append(s.result.Warnings, "SSH config line exceeds scan limit: "+path)
	}
}

func (s *sshScanner) line(path, line string, depth int) {
	fields, ok := sshConfigFields(line)
	if !ok {
		s.result.Warnings = append(s.result.Warnings, "Unsupported SSH config syntax: "+path)
		return
	}
	if len(fields) < 2 {
		return
	}
	switch strings.ToLower(fields[0]) {
	case "host":
		for _, host := range fields[1:] {
			s.host(path, host)
		}
	case "include":
		for _, pattern := range fields[1:] {
			s.include(path, pattern, depth)
		}
	}
}

func (s *sshScanner) host(path, host string) {
	if len(s.result.Aliases) >= 512 || !sshAlias.MatchString(host) || s.hosts[host] {
		return
	}
	s.hosts[host] = true
	s.result.Aliases = append(s.result.Aliases, sshAliasEntry{host, path})
}

func (s *sshScanner) include(source, pattern string, depth int) {
	if len(s.files) >= 64 || depth >= 8 {
		return
	}
	if strings.ContainsAny(pattern, "$%`\\") {
		s.result.Warnings = append(s.result.Warnings, "Unsupported SSH Include expansion: "+source)
		return
	}
	if strings.HasPrefix(pattern, "~/") {
		pattern = filepath.Join(s.home, pattern[2:])
	}
	if !filepath.IsAbs(pattern) {
		base := filepath.Join(s.home, ".ssh")
		if strings.HasPrefix(source, "/etc/ssh/") {
			base = "/etc/ssh"
		}
		pattern = filepath.Join(base, pattern)
	}
	for _, p := range boundedSSHGlob(pattern) {
		if len(s.files) >= 64 {
			break
		}
		s.file(p, depth+1)
	}
}

// boundedSSHGlob avoids reading an unbounded directory for Include patterns.
func boundedSSHGlob(pattern string) []string {
	paths := []string{"/"}
	for _, part := range strings.Split(strings.TrimPrefix(filepath.Clean(pattern), "/"), "/") {
		paths = sshGlobSegment(paths, part)
		if len(paths) == 0 {
			return nil
		}
	}
	return paths
}

func sshGlobSegment(paths []string, part string) []string {
	if !strings.ContainsAny(part, "*?[") {
		for i, p := range paths {
			paths[i] = filepath.Join(p, part)
		}
		return paths
	}
	var matches []string
	for _, path := range paths {
		matches = append(matches, sshGlobDirectory(path, part)...)
		if len(matches) >= 64 {
			return matches[:64]
		}
	}
	return matches
}

func sshGlobDirectory(path, part string) []string {
	var matches []string
	for _, name := range sshDirectoryNames(path) {
		ok, _ := filepath.Match(part, name)
		if ok {
			matches = append(matches, filepath.Join(path, name))
		}
		if len(matches) >= 64 {
			break
		}
	}
	return matches
}

func sshDirectoryNames(path string) []string {
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NONBLOCK, 0)
	if err != nil {
		return nil
	}
	defer func() { _ = f.Close() }()
	names, _ := f.Readdirnames(512)
	return names
}

// sshConfigFields handles only literal config tokens, never shell evaluation.
func sshConfigFields(line string) ([]string, bool) {
	line = strings.TrimSpace(line)
	end := strings.IndexAny(line, " =\t")
	if end < 0 {
		return strings.Fields(line), true
	}
	key := line[:end]
	rest := strings.TrimSpace(line[end:])
	rest = strings.TrimSpace(strings.TrimPrefix(rest, "="))
	if !strings.EqualFold(key, "host") && !strings.EqualFold(key, "include") {
		return []string{key}, true
	}
	args, ok := sshConfigArgs(rest)
	return append([]string{key}, args...), ok
}

func sshConfigArgs(line string) ([]string, bool) {
	var args []string
	for len(line) > 0 {
		if line[0] == '#' {
			break
		}
		token, rest, ok := sshConfigToken(line)
		if !ok {
			return nil, false
		}
		args = append(args, token)
		line = strings.TrimSpace(rest)
	}
	return args, true
}

func sshConfigToken(line string) (string, string, bool) {
	if line[0] == '"' || line[0] == '\'' {
		end := strings.IndexByte(line[1:], line[0])
		if end < 0 {
			return "", "", false
		}
		end++
		rest := line[end+1:]
		if rest != "" && !strings.ContainsAny(rest[:1], " \t#") {
			return "", "", false
		}
		return line[1:end], rest, true
	}
	end := strings.IndexAny(line, " \t#")
	if end < 0 {
		end = len(line)
	}
	token := line[:end]
	return token, line[end:], !strings.ContainsAny(token, "\\\"'")
}
