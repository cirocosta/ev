// Command ev-api generates or checks the public HTTP contract.
package main

import (
	"bytes"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"

	"github.com/cirocosta/ev/internal/apicontract"
)

func main() {
	check := flag.Bool("check", false, "fail if the checked-in contract differs")
	output := flag.String("output", "api/openapi.yaml", "contract output path")
	flag.Parse()
	if err := run(*output, *check); err != nil {
		_, _ = fmt.Fprintln(os.Stderr, "ev-api:", err)
		os.Exit(1)
	}
}

func run(path string, check bool) error {
	data, err := apicontract.Document()
	if err != nil {
		return err
	}
	if check {
		if err := checkFile(path, data); err != nil {
			return err
		}
		return fixturesFile(filepath.Join(filepath.Dir(path), "testdata", "fixtures.json"), true)
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	if err := os.WriteFile(path, data, 0o644); err != nil {
		return err
	}
	return fixturesFile(filepath.Join(filepath.Dir(path), "testdata", "fixtures.json"), false)
}

func checkFile(path string, data []byte) error {
	current, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	if !bytes.Equal(current, data) {
		return errors.New("HTTP contract changed; run go run ./cmd/ev-api and commit the result")
	}
	return nil
}

func fixturesFile(path string, check bool) error {
	data, err := apicontract.Fixtures()
	if err != nil {
		return err
	}
	if check {
		return checkFile(path, data)
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	return os.WriteFile(path, data, 0o644)
}
