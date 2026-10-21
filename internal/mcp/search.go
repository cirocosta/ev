package mcp

import (
	"encoding/json"
	"math"
	"sort"
	"strings"
	"unicode"

	"github.com/cirocosta/ev/internal/llm"
)

const searchBudget = 16 << 10

type searchDocument struct {
	match  Match
	terms  map[string]int
	length int
	score  float64
	exact  bool
}

func searchDocuments(server string, tools map[string]llm.ToolSpec, browse bool) []searchDocument {
	documents := make([]searchDocument, 0, len(tools))
	for remote, spec := range tools {
		document := searchDocument{match: Match{server, remote, spec.Description}}
		if !browse {
			document.terms = map[string]int{}
			text := server + " " + remote + " " + spec.Description + " " + searchProperties(
				spec.Parameters,
			)
			for _, token := range searchTokens(text) {
				document.terms[token]++
				document.length++
			}
		}
		documents = append(documents, document)
	}
	return documents
}

// only property names aid discovery; schema values and nested schemas do not.
func searchProperties(raw json.RawMessage) string {
	var schema struct {
		Properties map[string]json.RawMessage `json:"properties"`
	}
	if json.Unmarshal(raw, &schema) != nil {
		return ""
	}
	names := make([]string, 0, len(schema.Properties))
	for name := range schema.Properties {
		names = append(names, name)
	}
	sort.Strings(names)
	return strings.Join(names, " ")
}

func searchMatches(documents []searchDocument, query string) []Match {
	query = strings.TrimSpace(query)
	if query != "" {
		documents = rankDocuments(documents, query)
	}
	sort.Slice(documents, func(i, j int) bool {
		a, b := documents[i], documents[j]
		if a.exact != b.exact {
			return a.exact
		}
		if a.score != b.score {
			return a.score > b.score
		}
		if a.match.Server != b.match.Server {
			return a.match.Server < b.match.Server
		}
		return a.match.RemoteName < b.match.RemoteName
	})
	return boundedMatches(documents)
}

func boundedMatches(documents []searchDocument) []Match {
	matches := []Match{}
	size := 2
	for _, document := range documents {
		encoded, _ := json.Marshal(document.match)
		added := len(encoded)
		if len(matches) > 0 {
			added++
		}
		if size+added > searchBudget {
			continue
		}
		size += added
		matches = append(matches, document.match)
	}
	return matches
}

// rebuild from the current catalogs rather than maintain another invalidation path.
func rankDocuments(documents []searchDocument, query string) []searchDocument {
	tokens := searchTokens(query)
	frequencies, average := searchStatistics(documents, tokens)
	if average == 0 || len(tokens) == 0 {
		return nil
	}
	ranked := documents[:0]
	for _, document := range documents {
		document.score = documentScore(document, tokens, frequencies, len(documents), average)
		document.exact = strings.EqualFold(document.match.RemoteName, query)
		if document.score > 0 || document.exact {
			ranked = append(ranked, document)
		}
	}
	return ranked
}

func searchStatistics(documents []searchDocument, tokens []string) (map[string]int, float64) {
	frequencies := make(map[string]int, len(tokens))
	for _, token := range tokens {
		frequencies[token] = 0
	}
	total := 0
	for _, document := range documents {
		total += document.length
		for token := range frequencies {
			if document.terms[token] > 0 {
				frequencies[token]++
			}
		}
	}
	if len(documents) == 0 {
		return frequencies, 0
	}
	return frequencies, float64(total) / float64(len(documents))
}

func documentScore(
	document searchDocument,
	tokens []string,
	frequencies map[string]int,
	count int,
	average float64,
) float64 {
	const k1, b = 1.2, 0.75
	normalization := 1 - b + b*float64(document.length)/average
	score := 0.0
	// query order makes floating-point accumulation deterministic, unlike map order.
	for _, token := range tokens {
		frequency := float64(document.terms[token])
		if frequency == 0 {
			continue
		}
		df := float64(frequencies[token])
		idf := math.Log(1 + (float64(count)-df+0.5)/(df+0.5))
		score += idf * frequency * (k1 + 1) / (frequency + k1*normalization)
	}
	return score
}

// split snake_case, camelCase and acronym boundaries without discarding Unicode letters.
func searchTokens(text string) []string {
	characters := []rune(text)
	tokens := []string{}
	start := 0
	for i, character := range characters {
		if !unicode.IsLetter(character) && !unicode.IsNumber(character) {
			if start < i {
				tokens = append(tokens, strings.ToLower(string(characters[start:i])))
			}
			start = i + 1
		} else if i > start && searchWordBoundary(characters, i) {
			tokens = append(tokens, strings.ToLower(string(characters[start:i])))
			start = i
		}
	}
	if start < len(characters) {
		tokens = append(tokens, strings.ToLower(string(characters[start:])))
	}
	return tokens
}

func searchWordBoundary(characters []rune, i int) bool {
	if !unicode.IsUpper(characters[i]) {
		return false
	}
	return unicode.IsLower(characters[i-1]) ||
		i+1 < len(characters) && unicode.IsLower(characters[i+1])
}
