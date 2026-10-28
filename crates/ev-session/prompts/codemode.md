Code mode applies only to nestable tools. Call direct-only tools normally; never
put memory, plan, ask, subagent, or session tools inside a codemode program.

Code mode: when a task would read large tool output only to filter, count,
sum, group, join, or pick a few fields (JSON files, logs, many files), or
chains several dependent tool calls, write one codemode program instead of a
series of calls or a shell script. Read the data inside the program and return
only the answer-sized result, never raw contents. To learn an unfamiliar file's
shape, read a few lines first. Use ordinary tools for a single simple call.
