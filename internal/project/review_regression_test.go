package project

import (
	"context"
	"os"
	"path/filepath"
	"testing"
)

func TestAdminPathsByLocation(t *testing.T) {
	for _, name := range []string{"refs/heads/replace", "refs/tags/shallow", "refs/heads/feature/alternates", "refs/tags/topic.promisor", "commondir", "gitdir", "shallow", "info/grafts", "objects/info/alternates", "refs/replace/abc", "objects/pack/pack-abc.promisor"} {
		t.Run(name, func(t *testing.T) {
			root := canonicalTemp(t)
			for _, dir := range []string{"objects", "refs"} {
				if err := os.Mkdir(filepath.Join(root, dir), 0o700); err != nil {
					t.Fatal(err)
				}
			}
			path := filepath.Join(root, filepath.FromSlash(name))
			if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, []byte("abc\n"), 0o600); err != nil {
				t.Fatal(err)
			}
			safe := name == "refs/heads/replace" || name == "refs/tags/shallow" ||
				name == "refs/heads/feature/alternates" ||
				name == "refs/tags/topic.promisor"
			if err := safeAdmin(root); (err == nil) != safe {
				t.Fatalf("safe=%v err=%v", safe, err)
			}
		})
	}
}

func TestRawAttributeSyntax(t *testing.T) {
	for _, attrs := range []string{"text diff", "ident diff", "\"text quoted\" diff", "* -text -ident -crlf -eol -working-tree-encoding !text", "[attr]raw -text diff\n* raw", "* custom=value", "* -binary", "* !binary"} {
		t.Run(attrs, func(t *testing.T) {
			if err := validateAttributes(attrs); err != nil {
				t.Fatal(err)
			}
		})
	}
	for _, attrs := range []string{"* text", "* text=auto", "* eol=crlf", "* ident", "* working-tree-encoding=UTF-16", "* filter=lfs", "[attr]convert text\n* convert"} {
		t.Run(attrs, func(t *testing.T) {
			if err := validateAttributes(attrs); err == nil {
				t.Fatal("conversion accepted")
			}
		})
	}
}

func TestRawAttributesCheckout(t *testing.T) {
	p, w, _ := fixture(t)
	attrs := "text diff\nident diff\n\"text quoted\" diff\n[attr]raw -text -ident\n* raw custom=value\n"
	if err := os.WriteFile(
		filepath.Join(w.Endpoint, ".gitattributes"),
		[]byte(attrs),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	const raw = "raw\r\n$Id$\r\n"
	if err := os.WriteFile(filepath.Join(w.Endpoint, "file"), []byte(raw), 0o600); err != nil {
		t.Fatal(err)
	}
	fixtureGit(t, w.Endpoint, "add", ".gitattributes", "file")
	fixtureGit(t, w.Endpoint, "commit", "-m", "raw attributes")
	base, err := p.Select(context.Background(), w)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.Checkout(context.Background(), w, base, RecipeKey(w, base)); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(filepath.Join(w.Path, "file"))
	if err != nil || string(data) != raw {
		t.Fatalf("%q %v", data, err)
	}
}

func TestPublishedRefNames(t *testing.T) {
	p, w, _ := fixture(t)
	ctx := context.Background()
	base, err := p.Select(ctx, w)
	if err != nil {
		t.Fatal(err)
	}
	recipe := RecipeKey(w, base)
	if err := p.Checkout(ctx, w, base, recipe); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"replace", "shallow", "feature/alternates", "topic.promisor"} {
		fixtureGit(t, w.Path, "branch", name)
		fixtureGit(t, w.Path, "tag", name)
	}
	for _, packed := range []bool{false, true} {
		if packed {
			fixtureGit(t, w.Path, "pack-refs", "--all", "--prune")
		}
		if err := p.Verify(w, recipe); err != nil {
			t.Fatal(err)
		}
		if err := p.Checkout(ctx, w, base, recipe); err != nil {
			t.Fatal(err)
		}
	}
}

func TestPackedReplacementRefs(t *testing.T) {
	root := canonicalTemp(t)
	for _, dir := range []string{"objects", "refs"} {
		if err := os.Mkdir(filepath.Join(root, dir), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.WriteFile(
		filepath.Join(root, "packed-refs"),
		[]byte(
			"0123456789012345678901234567890123456789 refs/replace/0123456789012345678901234567890123456789\n",
		),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	if err := safeAdmin(root); err == nil {
		t.Fatal("packed replacement ref accepted")
	}
}
