package apicontract

import (
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/memory"
	"github.com/cirocosta/ev/internal/nativefile"
	"github.com/cirocosta/ev/internal/notify"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/voice"
	"github.com/cirocosta/ev/sdk/go/message"
)

func operations() []operation {
	var out []operation
	out = append(out, projectsOperations()...)
	out = append(out, providersOperations()...)
	out = append(out, sSHOperations()...)
	out = append(out, serverOperations()...)
	out = append(out, mCPOperations()...)
	out = append(out, memoryOperations()...)
	out = append(out, notificationsOperations()...)
	out = append(out, routinesOperations()...)
	out = append(out, sessionsOperations()...)
	out = append(out, voiceOperations()...)
	for i := range out {
		describeOperation(&out[i])
	}
	return out
}

func projectsOperations() []operation {
	return []operation{
		jsonOperation(
			"DELETE",
			"/v1/projects/{alias}",
			"mutateProjectDelete",
			"Update or remove a project target",
			projectRemoval{},
			projectRemoved{},
		),
		jsonOperation(
			"GET",
			"/v1/projects",
			"projects",
			"List configured project targets",
			nil,
			[]server.ConfiguredProject{},
		),
		jsonOperation(
			"GET",
			"/v1/projects/{alias}",
			"project",
			"Read a configured project target",
			nil,
			server.ConfiguredProject{},
		),
		jsonOperation(
			"POST",
			"/v1/project-sessions",
			"createProject",
			"Provision a managed project session",
			server.ProjectCreateRequest{},
			server.ProjectFrame{},
		),
		jsonOperation(
			"PUT",
			"/v1/projects/{alias}",
			"mutateProjectPut",
			"Update or remove a project target",
			projectMutation{},
			server.ConfiguredProject{},
		),
	}
}

func providersOperations() []operation {
	return []operation{
		jsonOperation(
			"DELETE",
			"/v1/provider-settings/{id}/key",
			"providerKeyDelete",
			"Change machine-local provider authentication",
			server.ProviderKeyRequest{},
			server.ProviderSettings{},
		),
		jsonOperation(
			"GET",
			"/v1/provider-settings",
			"providerSettings",
			"Read redacted provider settings",
			nil,
			server.ProviderSettings{},
		),
		jsonOperation(
			"POST",
			"/v1/provider-settings/{id}/key",
			"providerKeyPost",
			"Change machine-local provider authentication",
			server.ProviderKeyRequest{},
			server.ProviderSettings{},
		),
		jsonOperation(
			"PUT",
			"/v1/provider-defaults",
			"saveProviderDefaults",
			"Replace default provider assignments",
			server.ProviderDefaultsRequest{},
			server.ProviderSettings{},
		),
		jsonOperation(
			"PUT",
			"/v1/provider-settings",
			"saveProviderSettings",
			"Replace provider connections",
			server.ProviderSettingsRequest{},
			server.ProviderSettings{},
		),
	}
}

func sSHOperations() []operation {
	return []operation{
		jsonOperation(
			"DELETE",
			"/v1/ssh/operations/{id}",
			"sshOperationsDelete",
			"Inspect or cancel an SSH setup operation",
			nil,
			sshOperation{},
		),
		jsonOperation(
			"GET",
			"/v1/ssh/aliases",
			"sshAliases",
			"List local SSH configuration suggestions",
			nil,
			sshAliases{},
		),
		jsonOperation(
			"GET",
			"/v1/ssh/operations/{id}",
			"sshOperationsGet",
			"Inspect or cancel an SSH setup operation",
			nil,
			sshOperation{},
		),
		jsonOperation(
			"POST",
			"/v1/ssh/operations",
			"sshOperationsPost",
			"Inspect or cancel an SSH setup operation",
			sshRequest{},
			sshOperation{},
		),
	}
}

func serverOperations() []operation {
	return []operation{
		jsonOperation(
			"GET",
			"/v1/activity",
			"activity",
			"Read activity in a time window",
			nil,
			server.ActivityReply{},
		),
		jsonOperation(
			"GET",
			"/v1/info",
			"info",
			"Describe server compatibility and capabilities",
			nil,
			server.Info{},
		),
		jsonOperation(
			"GET",
			"/v1/machine",
			"report",
			"Inspect executing-machine processes and projects",
			nil,
			server.MachineReport{},
		),
		jsonOperation(
			"GET",
			"/v1/machines",
			"machines",
			"Discover local server connections and workers",
			nil,
			[]server.Machine{},
		),
		jsonOperation(
			"GET",
			"/v1/models",
			"models",
			"List configured models and efforts",
			nil,
			server.Models{},
		),
		jsonOperation("POST", "/v1/shutdown", "shutdown", "Stop the local server", nil, empty{}),
	}
}

func mCPOperations() []operation {
	return []operation{
		jsonOperation(
			"GET",
			"/v1/mcp",
			"listMCP",
			"List usable MCP configuration",
			nil,
			server.MCPList{},
		),
		jsonOperation(
			"GET",
			"/v1/mcp/{name}",
			"showMCP",
			"Inspect local MCP configuration",
			nil,
			mcpInspection{},
		),
		jsonOperation(
			"POST",
			"/v1/mcp",
			"mutateMCP",
			"Change local MCP configuration or trust",
			server.MCPMutation{},
			empty{},
		),
	}
}

func memoryOperations() []operation {
	return []operation{
		jsonOperation(
			"GET",
			"/v1/memory",
			"memoryList",
			"List facts in the selected scope",
			nil,
			server.MemoryReply{},
		),
		jsonOperation(
			"GET",
			"/v1/memory/digest",
			"memoryDigest",
			"Read project fact digests",
			nil,
			server.Digests{},
		),
		jsonOperation(
			"GET",
			"/v1/memory/facts/{id}/history",
			"memoryHistory",
			"Read recorded fact versions",
			nil,
			server.FactHistory{},
		),
		jsonOperation(
			"GET",
			"/v1/memory/proposals",
			"memoryProposals",
			"List open memory proposals",
			nil,
			server.Proposals{},
		),
		jsonOperation(
			"GET",
			"/v1/memory/versions",
			"memoryVersions",
			"Read all versions of project facts",
			nil,
			server.Versions{},
		),
		jsonOperation(
			"GET",
			"/v1/memory/watch",
			"memoryWatch",
			"Replay and follow stored fact versions",
			nil,
			event.Version{},
		),
		jsonOperation(
			"POST",
			"/v1/memory/facts",
			"memoryAdd",
			"Add a fact",
			server.AddFactRequest{},
			event.Fact{},
		),
		jsonOperation(
			"POST",
			"/v1/memory/facts/{id}",
			"memoryChange",
			"Edit or move a fact",
			server.ChangeFactRequest{},
			event.Fact{},
		),
		jsonOperation(
			"POST",
			"/v1/memory/proposals/{id}",
			"memoryDecide",
			"Accept or reject a memory proposal",
			server.DecideRequest{},
			memory.Proposal{},
		),
	}
}

func notificationsOperations() []operation {
	return []operation{
		jsonOperation(
			"GET",
			"/v1/notifications",
			"notifications",
			"List notifications",
			nil,
			notify.List{},
		),
		jsonOperation(
			"GET",
			"/v1/notifications/events",
			"notificationEvents",
			"Follow notification snapshots and changes",
			nil,
			notify.Frame{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/verdicts",
			"verdicts",
			"Read session audit verdicts",
			nil,
			server.Verdicts{},
		),
		jsonOperation(
			"POST",
			"/v1/notifications/act",
			"act",
			"Run a notification action",
			server.ActRequest{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/notifications/dismiss",
			"dismissNotification",
			"Dismiss a notification",
			server.DismissRequest{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/notifications/read",
			"readNotifications",
			"Mark selected or all notifications read",
			server.ReadRequest{},
			empty{},
		),
	}
}

func routinesOperations() []operation {
	return []operation{
		jsonOperation(
			"GET",
			"/v1/routines",
			"listRoutines",
			"List configured routines",
			nil,
			server.Routines{},
		),
		jsonOperation(
			"POST",
			"/v1/routines",
			"putRoutine",
			"Create or update a routine",
			routine.Job{},
			server.RoutineView{},
		),
		jsonOperation(
			"POST",
			"/v1/routines/delete",
			"deleteRoutine",
			"Delete a routine",
			server.RoutineRequest{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/routines/preview",
			"previewRoutine",
			"Preview a schedule without starting work",
			server.PreviewRequest{},
			server.Preview{},
		),
		jsonOperation(
			"POST",
			"/v1/routines/run",
			"runRoutine",
			"Schedule a routine to run now",
			server.RoutineRequest{},
			empty{},
		),
	}
}

func sessionsOperations() []operation {
	return []operation{
		jsonOperation(
			"GET",
			"/v1/sessions",
			"list",
			"List session summaries",
			nil,
			[]session.Info{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/blobs/{ref}",
			"download",
			"Read immutable attachment bytes",
			nil,
			nil,
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/changes",
			"changes",
			"List files changed by a session",
			nil,
			server.Changes{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/events",
			"events",
			"Replay session events and follow live changes",
			nil,
			event.Event{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/file",
			"readFile",
			"Read an editable workspace file",
			nil,
			nativefile.File{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/files",
			"listFiles",
			"List a workspace directory",
			nil,
			nativefile.DirectoryListing{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/files/all",
			"listAllFiles",
			"List workspace file paths",
			nil,
			[]string{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/files/status",
			"listFileStatus",
			"Read workspace directory git status",
			nil,
			nativefile.DirectoryStatus{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/image",
			"image",
			"Read a workspace image",
			nil,
			nil,
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/skill/file",
			"readSkillFile",
			"Read an installed skill file",
			nil,
			nativefile.File{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/skill/files",
			"listSkillFiles",
			"List an installed skill directory",
			nil,
			nativefile.DirectoryListing{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/skill/files/status",
			"listSkillFileStatus",
			"Read an installed skill directory git status",
			nil,
			nativefile.DirectoryStatus{},
		),
		jsonOperation(
			"GET",
			"/v1/sessions/{id}/skill/image",
			"skillImage",
			"Read an installed skill image",
			nil,
			nil,
		),
		jsonOperation(
			"POST",
			"/v1/sessions",
			"create",
			"Create or recover a session with a chosen identity",
			server.CreateRequest{},
			session.Info{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/answer",
			"answer",
			"Answer a session question",
			event.Answer{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/aside",
			"aside",
			"Create an aside at a recorded boundary",
			server.AsideRequest{},
			session.Info{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/aside-close",
			"closeAside",
			"Close an aside after its current turn",
			nil,
			session.Info{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/blobs",
			"upload",
			"Upload an image attachment",
			nil,
			message.Attachment{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/claim",
			"claim",
			"Take session control",
			nil,
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/close",
			"close",
			"Archive a session and release its workspace",
			server.CloseRequest{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/decide",
			"decide",
			"Answer an approval request",
			event.Decision{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/delete",
			"delete",
			"Delete archived session history",
			server.DeleteRequest{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/discard",
			"discard",
			"Discard queued input",
			server.DiscardRequest{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/file",
			"saveFile",
			"Save a workspace file with its version token",
			nativefile.File{},
			nativefile.File{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/fork",
			"fork",
			"Fork recorded history into a new session",
			server.ForkRequest{},
			session.Info{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/goal",
			"goal",
			"Change the session goal",
			event.GoalChange{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/input",
			"input",
			"Submit idempotent session input",
			event.Input{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/interrupt",
			"interrupt",
			"Interrupt a specific running turn",
			server.InterruptRequest{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/label",
			"refreshLabel",
			"Regenerate the automatic session label",
			nil,
			event.Label{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/meta",
			"meta",
			"Change session title or description",
			metaRequest{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/planning",
			"planning",
			"Enable or disable planning",
			event.PlanningChange{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/settings",
			"configure",
			"Change next-turn model settings",
			event.Change{},
			empty{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/side-question",
			"sideQuestion",
			"Ask a question from recorded context",
			server.SideQuestionRequest{},
			session.SideAnswer{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/skill/file",
			"saveSkillFile",
			"Save an installed skill file with its version token",
			nativefile.File{},
			nativefile.File{},
		),
		jsonOperation(
			"POST",
			"/v1/sessions/{id}/voice",
			"voice",
			"Append a session voice event",
			event.Voice{},
			empty{},
		),
	}
}

func voiceOperations() []operation {
	return []operation{
		jsonOperation(
			"GET",
			"/v1/voice",
			"voiceState",
			"Read local voice attachment state",
			nil,
			voice.State{},
		),
		jsonOperation(
			"GET",
			"/v1/voice/events",
			"voiceEvents",
			"Follow local voice state and transcripts",
			nil,
			voice.Frame{},
		),
		jsonOperation(
			"POST",
			"/v1/voice",
			"voiceControl",
			"Control local spoken interaction",
			voice.Control{},
			voice.State{},
		),
	}
}
