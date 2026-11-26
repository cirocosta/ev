# Start a desktop session with sources

Use **Add sources** on Home to prepare named working copies on the machine that
will run the session. That server needs access to the sources. For Jira, use
an issue's browse URL on the server's configured Jira site. The server reads
it with its shared Jira account, not your browser sign-in. A capture remains
in ev independently of later changes to upstream permissions; only capture
material appropriate for the session's readers.

1. Open Home with Cmd-N and select **Add sources** above the message box.
2. Enter a unique **Folder name**. Choose a **Source type** and enter its
   URL. **Git repository** is the default and requires an explicit **Branch**.
   To pin it to a commit, open **Advanced** and enter the full 40-character
   lowercase hexadecimal commit hash.
3. Select **Add source** to validate and accept the entry locally. Use **Edit**
   or **Remove** next to an accepted source. Esc or the disclosure hides the
   form without discarding your work. To start a fresh session, first apply any
   pending edit or choose **Cancel** to keep the last accepted list.
4. Type a first message separately and press Enter in the message box, or
   choose **Start** with no message. The viewer waits for preparation before
   handing off a message; a source-only start sends no message. If the server
   refuses the start, **Retry** on the unchanged page resends the same request.
   If the answer is lost, **Retry** is the only start action on that page, even
   after edits or filter changes. It sends the original request to the original
   machine, because the session may already exist.

An `@repo:OWNER/REPO[#BRANCH]` mention comes before the sources in the form.
Its checkout name must not collide with an explicit folder name. Neither kind
of source can be combined with an in-place directory.

For a batch, open **Advanced > Edit batch**. Enter one source per line, in the
order you want them applied. Select **Apply batch** or press Cmd-Enter to
validate and accept the list locally:

```text
code=git:https://github.com/acme/app.git#main
review=github-pr:https://github.com/acme/app/pull/42
ticket=jira:https://acme.atlassian.net/browse/APP-42
```

In the batch editor, use a second `#` after the Git branch to supply a commit.
A GitHub PR includes its pinned head checkout and a capture of
its discussion. Jira writes `issue.json` with the selected issue's identity,
summary, description, labels, status, and type. It does not capture comments,
parents, epics, subtasks, related issues, or attachments. See [Volumes](../volumes.md)
for workspace behavior and [GitHub](../github.md#a-pull-request-as-a-session-input)
for PR capture details.
