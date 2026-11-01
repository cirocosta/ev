# Forks

A fork is an independent continuation of a recorded message. It shares the
origin's working directory, not ownership of the origin's session or subagents.
It appears as a separate sidebar session, initially titled **Fork of
\<origin title>**. Existing forks are not renamed automatically.

## Create a fork

Use a message's fork control to create an idle fork through that message.
`/fork` opens the existing composer at the last recorded message. An optional
prompt and images go only to the new fork. With neither, the fork stays idle;
creation does not invent a user message or start a model turn. Remove review
comments before entering fork mode; those comments remain with the origin.

The target receives its own copies of selected image uploads before the first
input is submitted. Retry sends the original prompt, images and request identity,
not later draft edits. An already uploaded image can be reused from the fork even
if the origin has since disappeared. New or changed draft images remain unsent.

## Follow provenance

Neutral transcript links show **Fork created: ...** at the chosen origin message
and **Forked from ...** after the inherited history. The first opens the fork;
the second opens the exact origin message after replay, rather than the origin's
last saved scroll position. Long titles truncate and expose their full text in a
tooltip. Links support mouse and keyboard activation.

These notes are durable provenance, not model messages. Renaming either session
does not rewrite their historical titles. Target creation precedes the origin
receipt; retry repairs a missing receipt without creating another fork. Older
forks keep their header origin link without gaining invented transcript markers.

Implementation: [lifecycle.rs](../../crates/ev-session/src/lifecycle.rs),
[forking.rs](../../crates/ev-view/src/session/forking.rs), and
[fork_composer.rs](../../crates/ev-view/src/session/fork_composer.rs).
