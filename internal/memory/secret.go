package memory

import (
	"math"
	"regexp"
	"strings"
	"unicode"
)

// secretPatterns match credentials by their shape: known token prefixes,
// private keys, credentials in URLs, and secrets assigned to a name.
var secretPatterns = []*regexp.Regexp{
	regexp.MustCompile(`-----BEGIN [A-Z ]*PRIVATE KEY-----`),
	regexp.MustCompile(`\b(gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})`),
	regexp.MustCompile(`\b(glpat-[A-Za-z0-9_-]{20,}|xox[abprs]-[A-Za-z0-9-]{10,})`),
	regexp.MustCompile(
		`\b(sk-(ant-|proj-)?[A-Za-z0-9_-]{20,}|(sk|rk)_(live|test)_[A-Za-z0-9]{16,})`,
	),
	regexp.MustCompile(`(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{16,}`),
	regexp.MustCompile(`\b(AKIA|ASIA)[0-9A-Z]{16}\b`),
	regexp.MustCompile(`\bAIza[0-9A-Za-z_-]{35}\b`),
	regexp.MustCompile(`\bya29\.[0-9A-Za-z_-]{20,}`),
	regexp.MustCompile(`\b(npm_[A-Za-z0-9]{36}|hf_[A-Za-z0-9]{30,}|tskey-[A-Za-z0-9-]{20,})`),
	regexp.MustCompile(`\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}`),
	regexp.MustCompile(`://[^/\s:@]+:[^/\s@]{3,}@`),
}

// assigned matches a value given to a name that holds secrets, such as
// password=hunter2 or "api_key": "abc123...".
var assigned = regexp.MustCompile(
	`(?i)(?:\b|_)(password|passwd|pwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|` +
		`client[_-]?secret)["']?\s*[:=]\s*["']?([^\s"',;]{4,})`,
)

// Secret reports whether text looks like it holds a credential, and in
// what way, without repeating the credential. It errs toward refusing:
// a fact never needs a secret's value, only where to find it.
func Secret(text string) (string, bool) {
	for _, p := range secretPatterns {
		if p.MatchString(text) {
			return "it looks like a token, key, or password", true
		}
	}
	if assignsSecret(text) {
		return "it assigns a value to a secret's name", true
	}
	for _, word := range strings.FieldsFunc(text, notTokenRune) {
		if randomLooking(word) {
			return "it holds a long random-looking string", true
		}
	}
	return "", false
}

// assignsSecret reports whether text gives a real value to a name that
// holds secrets: any value of a password, or one with digits otherwise.
func assignsSecret(text string) bool {
	for _, m := range assigned.FindAllStringSubmatch(text, -1) {
		if !placeholder(m[2]) && (password(m[1]) || strings.ContainsAny(m[2], "0123456789")) {
			return true
		}
	}
	return false
}

// password reports whether name holds a password, whose value may be
// any word; other names, such as token, often precede plain prose.
func password(name string) bool {
	name = strings.ToLower(name)
	return name == "password" || name == "passwd" || name == "pwd"
}

// placeholder reports whether value stands for a secret rather than
// being one: a variable, a template, a mask, or a file.
func placeholder(value string) bool {
	switch {
	case strings.ContainsAny(value[:1], "$<{[%*(") || strings.Trim(value, "*xX.") == "":
		return true
	case strings.HasPrefix(value, "~/") || strings.HasPrefix(value, "/"):
		return true
	}
	return false
}

func notTokenRune(r rune) bool {
	token := r < unicode.MaxASCII && (unicode.IsLetter(r) || unicode.IsDigit(r)) ||
		r == '+' || r == '_' || r == '-' || r == '='
	return !token
}

// randomLooking reports whether word is long, mixes upper and lower
// case letters with digits, and has the entropy of random text. Hex
// digests and UUIDs have one case and pass.
func randomLooking(word string) bool {
	if len(word) < 32 {
		return false
	}
	var upper, lower, digits int
	counts := make(map[rune]int)
	for _, r := range word {
		counts[r]++
		switch {
		case unicode.IsUpper(r):
			upper++
		case unicode.IsLower(r):
			lower++
		case unicode.IsDigit(r):
			digits++
		}
	}
	if upper == 0 || lower == 0 || digits < 2 {
		return false
	}
	entropy := 0.0
	n := float64(len(word))
	for _, c := range counts {
		p := float64(c) / n
		entropy -= p * math.Log2(p)
	}
	return entropy >= 4.0
}
