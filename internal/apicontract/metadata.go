package apicontract

import (
	"encoding/json"
	"reflect"
	"strings"

	"github.com/cirocosta/ev/internal/voice"
)

func describeOperation(o *operation) {
	name := operationName(o.id)
	o.client = clientOperations[name]
	o.local = localOperations[name]
	o.description = operationDescription(name)
	describeMedia(o, name)
	describeParameters(o, name)
	describeRequest(o, name)
	o.capability = capabilities[name]
}

func operationName(id string) string {
	for _, suffix := range []string{"Post", "Get", "Put", "Delete"} {
		if strings.HasSuffix(id, suffix) {
			return strings.TrimSuffix(id, suffix)
		}
	}
	return id
}

var clientOperations = map[string]bool{
	"fork":                true,
	"aside":               true,
	"closeAside":          true,
	"sideQuestion":        true,
	"events":              true,
	"changes":             true,
	"image":               true,
	"skillImage":          true,
	"readFile":            true,
	"listFiles":           true,
	"listFileStatus":      true,
	"listAllFiles":        true,
	"saveFile":            true,
	"readSkillFile":       true,
	"saveSkillFile":       true,
	"listSkillFiles":      true,
	"listSkillFileStatus": true,
	"input":               true,
	"upload":              true,
	"download":            true,
	"interrupt":           true,
	"discard":             true,
	"decide":              true,
	"answer":              true,
	"claim":               true,
	"configure":           true,
	"goal":                true,
	"planning":            true,
	"meta":                true,
	"refreshLabel":        true,
	"voice":               true,
	"close":               true,
	"activity":            true,
	"verdicts":            true,
	"notifications":       true,
	"notificationEvents":  true,
	"readNotifications":   true,
	"dismissNotification": true,
	"act":                 true,
	"listRoutines":        true,
	"putRoutine":          true,
	"deleteRoutine":       true,
	"runRoutine":          true,
	"previewRoutine":      true,
	"voiceState":          true,
	"voiceControl":        true,
	"voiceEvents":         true,
	"memoryList":          true,
	"memoryAdd":           true,
	"memoryChange":        true,
	"memoryHistory":       true,
	"memoryWatch":         true,
	"memoryProposals":     true,
	"memoryDecide":        true,
	"memoryDigest":        true,
	"memoryVersions":      true,
}

var localOperations = map[string]bool{
	"sshAliases":           true,
	"sshOperations":        true,
	"shutdown":             true,
	"machines":             true,
	"voiceState":           true,
	"voiceControl":         true,
	"voiceEvents":          true,
	"saveProviderSettings": true,
	"providerKey":          true,
	"showMCP":              true,
	"mutateMCP":            true,
}

var capabilities = map[string]string{
	"fork": "session-fork", "aside": "recorded-asides", "closeAside": "recorded-asides",
	"sideQuestion": "side-questions", "goal": "goals", "refreshLabel": "label-refresh",
	"projects": "projects", "project": "projects", "createProject": "projects",
	"mutateProject": "project-management", "providerSettings": "provider-settings",
	"saveProviderSettings": "provider-settings", "saveProviderDefaults": "provider-settings",
	"providerKey": "provider-settings", "close": "session-archive", "delete": "session-delete",
	"readFile": "workspace-files", "saveFile": "workspace-files", "listFiles": "workspace-files",
	"listFileStatus": "workspace-files", "listAllFiles": "workspace-files",
	"listMCP": "mcp", "showMCP": "mcp", "mutateMCP": "mcp",
}

func describeMedia(o *operation, name string) {
	if streamOperations[name] {
		o.media = "application/x-ndjson"
	}
	if imageOperations[name] {
		o.media = "image/*"
	}
	if name == "upload" {
		o.requestMedia = "*/*"
	}
	if strings.HasPrefix(name, "ssh") {
		o.jsonText = true
	}
	if o.id == "sshOperationsPost" {
		o.status = 202
	}
	if name == "createProject" || name == "mutateProject" {
		o.plain404 = true
	}
	if name == "close" {
		o.optionalBody = true
	}
	if name == "list" {
		o.cache = true
	}
	if name == "voiceEvents" {
		o.alternatives = []reflect.Type{
			reflect.TypeFor[voice.StateFrame](),
			reflect.TypeFor[voice.LevelFrame](),
			reflect.TypeFor[voice.TranscriptFrame](),
			reflect.TypeFor[voice.RequestFrame](),
			reflect.TypeFor[voice.PingFrame](),
		}
	}
}

var streamOperations = map[string]bool{
	"events": true, "createProject": true, "memoryWatch": true,
	"notificationEvents": true, "voiceEvents": true,
}

var imageOperations = map[string]bool{"image": true, "skillImage": true, "download": true}

func describeParameters(o *operation, name string) {
	o.parameters = append(o.parameters, parameters[name]...)
	if filePathOperations[name] {
		for i := range o.parameters {
			if o.parameters[i].name == "path" {
				o.parameters[i].required = true
				o.parameters[i].value["minLength"] = 1
			}
		}
	}
	if strings.Contains(o.path, "/skill/") {
		p := query("skill", "Exact installed skill catalog location on the executing machine.")
		p.required = true
		p.value["minLength"] = 1
		o.parameters = append(o.parameters, p)
	}
	if o.cache {
		o.parameters = append(
			o.parameters,
			parameter{
				name:        "If-None-Match",
				in:          "header",
				value:       schema{"type": "string"},
				description: "Previously returned ETag; matching representations return 304 with no body.",
			},
		)
	}
}

var filePathOperations = map[string]bool{
	"readFile":      true,
	"readSkillFile": true,
	"image":         true,
	"skillImage":    true,
}

var parameters = map[string][]parameter{
	"events": {
		{
			name: "after",
			in:   "query",
			value: schema{
				"type":    "integer",
				"minimum": 0,
				"maximum": json.Number("18446744073709551615"),
				"default": 0,
			},
			description: "Last delivered persisted sequence; replay starts after it.",
		},
		query(
			"claim",
			"Only the value 1 takes control when opening the stream. Omit after receiving the initial live frame.",
		),
	},
	"memoryWatch": {
		{
			name: "after",
			in:   "query",
			value: schema{
				"type":    "integer",
				"minimum": 0,
				"maximum": json.Number("18446744073709551615"),
				"default": 0,
			},
			description: "Last delivered stored fact-version sequence.",
		},
	},
	"activity": {
		query(
			"since",
			"RFC3339 timestamp or positive Go duration such as 1h; omitted means one hour ago.",
		),
	},
	"machines":      {query("refresh", "The value true forces peer discovery refresh.")},
	"image":         {query("path", "Workspace-relative image path.")},
	"skillImage":    {query("path", "Image path relative to the installed skill.")},
	"readFile":      {query("path", "Workspace-relative UTF-8 file path.")},
	"readSkillFile": {query("path", "File path relative to the installed skill.")},
	"listFiles": {
		query("path", "Workspace-relative directory; empty selects the root."),
		query("git", "The value defer skips git status; request files/status separately."),
	},
	"listSkillFiles": {
		query("path", "Directory relative to the installed skill; empty selects its root."),
		query("git", "The value defer skips git status."),
	},
	"listFileStatus": {query("path", "Workspace-relative directory; empty selects the root.")},
	"listSkillFileStatus": {
		query("path", "Directory relative to the installed skill; empty selects its root."),
	},
	"memoryList": {
		query(
			"session",
			"Session ID; selects session, project and machine facts when level is omitted.",
		),
		query("level", "Fact level: session, project, or machine."),
		query("scope", "Scope of the selected level; session ID or project repository key."),
		query("all", "The value 1 includes forgotten facts."),
	},
	"memoryHistory":  {query("session", "Include this session's recorded fact versions.")},
	"memoryVersions": {query("project", "Project repository identity key.")},
	"listMCP": {
		query(
			"cwd",
			"Absolute workspace path on the executing server; omitted uses its start directory.",
		),
		query(
			"connect",
			"Omit for catalog only; 1 explicitly probes tools and requires local Unix access.",
		),
	},
	"showMCP":   {query("cwd", "Absolute workspace path on the executing server.")},
	"mutateMCP": {query("cwd", "Absolute workspace path on the executing server.")},
}

func describeRequest(o *operation, name string) {
	o.required = requiredInput[name]
	o.constraints = inputConstraints[name]
	if name == "mutateProject" {
		o.constraints = projectConstraints(o.method)
		if o.method == "DELETE" {
			o.required = []string{"previous"}
		}
	}
}

var requiredInput = map[string][]string{
	"create": {"id"}, "fork": {"id", "seq"}, "aside": {"id", "seq", "input"},
	"input": {"id", "mode"}, "sideQuestion": {"question"},
	"memoryAdd": {"level", "text"}, "mutateProject": {"definition", "previous"},
	"createProject": {"id", "alias", "endpoint_hash", "repository"},
	"goal":          {"action"}, "voice": {"action"}, "voiceControl": {"action"},
	"mutateMCP": {"action", "name"}, "dismissNotification": {"id"}, "act": {"id", "action"},
	"putRoutine": {"id", "name", "prompt", "cwd"}, "runRoutine": {"id"}, "deleteRoutine": {"id"},
	"saveFile": {"path", "version"}, "saveSkillFile": {"path", "version"},
	"sshOperations": {"id", "host", "action"},
}

var inputConstraints = map[string]map[string]schema{
	"create":        {"id": sessionID()},
	"createProject": {"id": sessionID()},
	"putRoutine":    {"id": sessionID()},
	"runRoutine":    {"id": sessionID()},
	"deleteRoutine": {"id": sessionID()},
	"fork":          {"id": sessionID(), "seq": {"type": "integer", "minimum": 1}},
	"aside": {
		"id":    sessionID(),
		"seq":   {"type": "integer", "minimum": 1},
		"input": asideInputConstraint(),
	},
	"input": {
		"id":   sessionID(),
		"mode": {"type": "string", "enum": []string{"steer", "queue"}},
	},
	"sideQuestion": {"question": {"type": "string", "minLength": 1}},
	"memoryAdd": {
		"level": {"type": "string", "enum": []string{"session", "project", "machine"}},
		"text": {
			"type":        "string",
			"minLength":   1,
			"description": "Trim and collapse whitespace, then require 1 to 300 Unicode characters.",
		},
	},
	"goal": {
		"action": {"type": "string", "enum": []string{"set", "edit", "pause", "resume", "clear"}},
	},
	"voice": {"action": {"type": "string", "enum": []string{"start", "end", "utterance"}}},
	"voiceControl": {
		"action": {"type": "string", "enum": []string{"start", "stop", "mute", "unmute"}},
	},
	"mutateMCP": {
		"action": {
			"type": "string",
			"enum": []string{"add", "remove", "enable", "disable", "approve", "reject"},
		},
	},
	"sshOperations": {"action": {"type": "string", "enum": []string{"check", "start", "install"}}},
}

func sessionID() schema { return schema{"type": "string", "pattern": "^[0-9a-f]{32}$"} }

func operationDescription(name string) string {
	description := descriptions[name]
	if description == "" {
		description = "Uses the existing HTTP API and its stable error codes."
	}
	return description
}

var descriptions = map[string]string{
	"create":               "Reuse the same id after an ambiguous response. Omitted provider/model/effort/permissions use configured defaults. Environment overrides are honored only on the trusted local socket. General sessions cannot specify cwd or parent.",
	"events":               "One event JSON object per line. Replay persisted events after the cursor, then a live frame, then changes and keepalives. See streaming.md for ordering, reconnect and claim rules.",
	"close":                "An empty body selects safe cleanup. keep_workspace retains the workspace; force acknowledges discarding local edits. A reviewed archive cannot keep its workspace. Returns JSON {} on success.",
	"delete":               "Deletes archived history. Legacy workspace flags are ignored. This operation does not require X-Ev-Client in the current implementation.",
	"createProject":        "The body is bounded to 64 KiB and rejects unknown fields and trailing JSON. Progress/heartbeat frames are followed by exactly one result or error frame. Retry an ambiguous result using the identical body and id; no fallback to cwd creation.",
	"mutateProject":        "Strict optimistic update. previous is required and contains the displayed prior definition, or null when creating. PUT also requires definition. Conflicts return 409. Unavailable project management returns a plain text 404.",
	"listMCP":              "Catalog inspection is passive. connect=1 probes tools and requires local Unix access. Remote catalogs omit trust fingerprints and return redacted failures.",
	"providerKey":          "Machine-local credential mutation. revision must match the displayed provider configuration. POST source defaults to key; source may be key, auto, or logged-out. DELETE selects logged-out. Submitted keys are never returned.",
	"saveProviderSettings": "Requires trusted local access and an exact displayed revision. Requests reject unknown fields and trailing JSON. Secrets are supplied through the separate key endpoint.",
	"saveProviderDefaults": "Admitted remote callers may update default role assignments without changing provider connections. revision protects against stale writes.",
	"voiceControl":         "Local microphone and playback ownership belongs to the executing machine. Remote credentials do not grant this local-only capability.",
	"memoryWatch":          "Streams stored project/machine versions; session facts use the session event stream. A zero version is the replay boundary and keepalive. Epoch changes require refreshing the memory listing.",
	"notificationEvents":   "Starts with a complete notification snapshot, then versioned changes and ping frames. Reconnect by requesting a new snapshot; this stream has no session cursor.",
	"previewRoutine":       "Invalid schedules return 200 with an error field so editors can show validation while typing. Successful responses describe the next three run times.",
	"upload":               "Raw PNG, JPEG or GIF image bytes, at most 8 MiB; request Content-Type is not enforced. The response names immutable stored bytes; submit that ref in a later input.",
	"download":             "Immutable attachment bytes. Content-Type is detected from the image; Cache-Control is private, max-age=31536000, immutable.",
	"sshOperations":        "Local-only setup is asynchronous. Start or install requires the previous matching completed check, and only one operation runs at a time. IDs cannot be reused. JSON success bodies may be served without an explicit JSON Content-Type.",
	"sshAliases":           "Reads only local SSH configuration suggestions. Conditional SSH rules are not evaluated. JSON success body may be served without an explicit JSON Content-Type.",
}

func projectConstraints(method string) map[string]schema {
	definition := schema{
		"type":                 "object",
		"required":             []string{"repository", "base_branch"},
		"additionalProperties": false,
		"properties": map[string]schema{
			"repository":  {"type": "string", "minLength": 1},
			"base_branch": {"type": "string", "minLength": 1},
		},
	}
	if method == "DELETE" {
		return map[string]schema{"previous": definition}
	}
	return map[string]schema{
		"definition": definition,
		"previous":   {"anyOf": []schema{definition, {"type": "null"}}},
	}
}

func asideInputConstraint() schema {
	return schema{
		"type": "object", "required": []string{"id", "mode", "text"},
		"properties": map[string]schema{
			"id": sessionID(), "mode": {"const": "queue"}, "text": nonemptyString(),
			"review": {"type": "null"}, "voice": {"type": "null"},
			"resume":      {"enum": []any{"", nil}},
			"attachments": {"anyOf": []schema{{"type": "array", "maxItems": 0}, {"type": "null"}}},
		},
	}
}
