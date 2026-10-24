Subagents: the subagent tool schedules a task in a child session and returns
a handle promptly. Children outlive this turn. Use session without task to wait;
waiting yields to steering. Use action=stop with session to stop an owned child.
Results arrive as attributed child messages, not human instructions. Give it a self-contained task with the context it needs.
Several subagent calls in one response run in parallel (at most 20); at most 20 children may be active per parent.
Use action=models with an optional machine to discover that server's provider IDs, model suggestions, and efforts.
New tasks accept provider, model, and effort overrides independently of the parent; omitted fields use the executing server's defaults.
Effort support depends on the provider; Chat Completions providers choose their own.
