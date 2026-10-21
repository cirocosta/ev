package mcp

import (
	"encoding/json"
	"math"
	"slices"
	"sort"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/llm"
)

const searchBudget = 16 << 10

type searchDocument struct {
	match  Match
	params json.RawMessage
	score  float64
	exact  bool
}

func searchDocuments(server string, tools map[string]llm.ToolSpec) []searchDocument {
	documents := make([]searchDocument, 0, len(tools))
	for remote, spec := range tools {
		documents = append(documents, searchDocument{
			match:  Match{server, remote, spec.Description},
			params: spec.Parameters,
		})
	}
	return documents
}

// only property names aid discovery; schema values and nested schemas do not.
func searchProperties(raw json.RawMessage) map[string]struct{} {
	var schema struct {
		Properties map[string]struct{} `json:"properties"`
	}
	if json.Unmarshal(raw, &schema) != nil {
		return nil
	}
	return schema.Properties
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

// searchCounts holds, per document, how often each distinct query word
// occurs and how many words the document has: the whole of what BM25
// reads, without a term map per tool.
type searchCounts struct {
	words  []string
	counts []int
	length []int
}

// rebuild from the current catalogs rather than maintain another invalidation path.
func rankDocuments(documents []searchDocument, query string) []searchDocument {
	tokens := searchTokens(query)
	if len(tokens) == 0 || len(documents) == 0 {
		return nil
	}
	c := countDocuments(documents, tokens)
	frequencies, average := c.statistics()
	if average == 0 {
		return nil
	}
	ranked := documents[:0]
	for i, document := range documents {
		document.score = c.score(i, tokens, frequencies, len(documents), average)
		document.exact = strings.EqualFold(document.match.RemoteName, query)
		if document.score > 0 || document.exact {
			ranked = append(ranked, document)
		}
	}
	return ranked
}

func countDocuments(documents []searchDocument, tokens []string) searchCounts {
	c := searchCounts{length: make([]int, len(documents))}
	for _, token := range tokens {
		if !slices.Contains(c.words, token) {
			c.words = append(c.words, token)
		}
	}
	c.counts = make([]int, len(documents)*len(c.words))
	var scratch searchScratch
	for i, document := range documents {
		count := func(token []byte) { c.add(i, token) }
		scratch.each(document.match.Server, count)
		scratch.each(document.match.RemoteName, count)
		scratch.each(document.match.Description, count)
		for name := range searchProperties(document.params) {
			scratch.each(name, count)
		}
	}
	return c
}

// add counts a word of document i.
func (c searchCounts) add(document int, token []byte) {
	c.length[document]++
	for j, word := range c.words {
		if string(token) == word {
			c.counts[document*len(c.words)+j]++
			return
		}
	}
}

// statistics returns how many documents hold each distinct query word,
// and the average document length.
func (c searchCounts) statistics() ([]int, float64) {
	frequencies, total := make([]int, len(c.words)), 0
	for i, length := range c.length {
		total += length
		for j, count := range c.counts[i*len(c.words) : (i+1)*len(c.words)] {
			if count > 0 {
				frequencies[j]++
			}
		}
	}
	return frequencies, float64(total) / float64(len(c.length))
}

func (c searchCounts) score(
	document int,
	tokens []string,
	frequencies []int,
	count int,
	average float64,
) float64 {
	const k1, b = 1.2, 0.75
	normalization := 1 - b + b*float64(c.length[document])/average
	row := c.counts[document*len(c.words) : (document+1)*len(c.words)]
	score := 0.0
	// query order makes floating-point accumulation deterministic, and a
	// repeated query word counts each time.
	for _, token := range tokens {
		j := 0
		for c.words[j] != token {
			j++
		}
		frequency := float64(row[j])
		if frequency == 0 {
			continue
		}
		df := float64(frequencies[j])
		idf := math.Log(1 + (float64(count)-df+0.5)/(df+0.5))
		score += idf * frequency * (k1 + 1) / (frequency + k1*normalization)
	}
	return score
}

// searchTokens splits text into lowercase words, as documents are counted.
func searchTokens(text string) []string {
	tokens := []string{}
	var scratch searchScratch
	scratch.each(text, func(token []byte) { tokens = append(tokens, string(token)) })
	return tokens
}

// searchScratch keeps the buffers that splitting reuses across texts, so
// counting a catalog allocates nothing per word.
type searchScratch struct {
	runes []rune
	token []byte
}

// each calls emit with each lowercase word of text, split at non-letters,
// snake_case, camelCase and acronym boundaries, keeping Unicode letters.
// The word is only valid during the call.
func (s *searchScratch) each(text string, emit func([]byte)) {
	s.runes = s.runes[:0]
	for _, r := range text {
		s.runes = append(s.runes, r)
	}
	start := 0
	for i, character := range s.runes {
		if !unicode.IsLetter(character) && !unicode.IsNumber(character) {
			s.emit(start, i, emit)
			start = i + 1
		} else if i > start && searchWordBoundary(s.runes, i) {
			s.emit(start, i, emit)
			start = i
		}
	}
	s.emit(start, len(s.runes), emit)
}

// emit hands the lowercase runes from..to to fn, unless there are none.
func (s *searchScratch) emit(from, to int, fn func([]byte)) {
	if from >= to {
		return
	}
	s.token = s.token[:0]
	for _, r := range s.runes[from:to] {
		s.token = utf8.AppendRune(s.token, unicode.ToLower(r))
	}
	fn(s.token)
}

func searchWordBoundary(characters []rune, i int) bool {
	if !unicode.IsUpper(characters[i]) {
		return false
	}
	return unicode.IsLower(characters[i-1]) ||
		i+1 < len(characters) && unicode.IsLower(characters[i+1])
}
