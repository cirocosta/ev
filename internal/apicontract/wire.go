package apicontract

import (
	"encoding/json"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/project"
)

type empty struct{}

type sshRequest struct {
	ID       string `json:"id"`
	Host     string `json:"host"`
	Config   string `json:"config"`
	Socket   string `json:"socket"`
	Action   string `json:"action"`
	Previous string `json:"previous"`
}

type sshOperation struct {
	ID      string `json:"id"`
	State   string `json:"state"`
	Phase   string `json:"phase"`
	Message string `json:"message"`
	Socket  string `json:"socket"`
	Host    string `json:"host"`
	Config  string `json:"config"`
	OS      string `json:"os"`
	Arch    string `json:"arch"`
}

type sshAliasEntry struct {
	Host   string `json:"host"`
	Source string `json:"source"`
}

type sshAliases struct {
	Aliases  []sshAliasEntry `json:"aliases"`
	Warnings []string        `json:"warnings"`
}

type projectMutation struct {
	Definition *project.Definition `json:"definition"`
	Previous   json.RawMessage     `json:"previous"`
}

type projectRemoval struct {
	Previous json.RawMessage `json:"previous"`
}

type projectRemoved struct {
	Removed bool `json:"removed"`
}

type metaRequest struct {
	event.MetaChange
	IfTitle *event.Edited `json:"if_title"`
}

type mcpInspection struct {
	Entry  mcp.Entry  `json:"entry"`
	Server mcp.Server `json:"server"`
}
