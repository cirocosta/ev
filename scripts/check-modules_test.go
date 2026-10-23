package main

import "testing"

func TestClientBoundaryRejectsRootDependencies(t *testing.T) {
	for _, tc := range []struct {
		path string
		want bool
	}{
		{sdkModule, false},
		{sdkModule + "/event", false},
		{sdkModule + "/event [" + sdkModule + "/event.test]", false},
		{rootModule + "/internal/server", true},
		{rootModule, true},
		{rootModule + "/sdk/go-other", true},
		{rootModule + "/cli", true},
		{"encoding/json", false},
		{"example.com/http", false},
	} {
		t.Run(tc.path, func(t *testing.T) {
			if got := forbiddenDependency(
				listedPackage{ImportPath: tc.path},
				[]string{sdkModule},
			); got != tc.want {
				t.Fatalf("forbiddenDependency(%q) = %t, want %t", tc.path, got, tc.want)
			}
		})
	}
}

func TestCLIAllowsOnlySDKAndItsOwnPackages(t *testing.T) {
	allowed := []string{sdkModule, cliModule}
	for _, path := range []string{cliModule, cliModule + "/internal/term", sdkModule + "/api"} {
		if forbiddenDependency(listedPackage{ImportPath: path}, allowed) {
			t.Fatalf("client package rejected: %s", path)
		}
	}
	if !forbiddenDependency(listedPackage{ImportPath: rootModule + "/internal/event"}, allowed) {
		t.Fatal("CLI can import root event facade")
	}
}

func TestDependencyCheckUsesOwningModuleForTestPackages(t *testing.T) {
	for _, tc := range []struct {
		path   string
		module string
		want   bool
	}{
		{sdkModule + ".test", sdkModule, false},
		{sdkModule + "_test [" + sdkModule + ".test]", sdkModule, false},
		{sdkModule + "/event.test", sdkModule, false},
		{sdkModule + "/event_test [" + sdkModule + "/event.test]", sdkModule, false},
		{rootModule + "/internal/server.test", rootModule, true},
		{sdkModule + ".test", rootModule, true},
		{sdkModule + ".test", sdkModule + ".test", true},
		{sdkModule + "/server.test", sdkModule + "/server", true},
		{cliModule + ".test", cliModule, true},
	} {
		t.Run(tc.path+"/"+tc.module, func(t *testing.T) {
			p := listedPackage{ImportPath: tc.path, Module: &struct{ Path string }{tc.module}}
			if got := forbiddenDependency(p, []string{sdkModule}); got != tc.want {
				t.Fatalf("forbiddenDependency(%+v) = %t, want %t", p, got, tc.want)
			}
		})
	}
}

func TestSDKManifestCannotHideServerThroughReplacement(t *testing.T) {
	m := manifest{}
	m.Module.Path = sdkModule
	m.Replace = append(m.Replace, []byte(`{}`))
	if err := validateManifest(m, sdkModule); err == nil {
		t.Fatal("SDK replacement accepted")
	}
	m.Replace = nil
	m.Require = append(m.Require, struct{ Path string }{rootModule})
	if err := validateManifest(m, sdkModule); err == nil {
		t.Fatal("SDK root dependency accepted")
	}
}
