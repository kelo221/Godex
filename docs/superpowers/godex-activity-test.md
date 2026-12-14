# Godex desktop activity checks

Use the desktop `godex-preview` build and a disposable conversation. Keep
noise-free mode enabled initially. These steps check the desktop layout
preview in the [Godex spec](specs/2026-12-14-godex.md).

1. Ask for two reads, a search and a command between two messages. Expect one
   muted line counting completed actions by kind. Check that empty reasoning
   does not split it. A new user or assistant message starts a new group.
2. Expand the line, open a command and inspect its input and result. Collapse
   and reopen the group. Switch to another thread with the same row numbers.
   The new thread starts with its own details closed.
3. During a command, check its running status. Require approval and verify the
   request remains accessible. Reject or fail a command. Its card and status
   must stay visible between the surrounding groups. A successful command can
   join the group only after its result arrives.
4. Verify plan decisions, questions, todos, subagents, speech and image results
   stay visible. Edit a file with diagnostics and verify the error count is
   visible before opening the group. Fix that file within the same group and
   verify the count updates.
5. Disable noise-free mode. All individual cards should appear in order.
   Re-enable it, open the sidebar and agent dock, and narrow the window.
   Confirm the action summary truncates before the diagnostics badge,
   messages have more breathing room than activity, and the transcript
   remains readable in English and Chinese with Nosferatu and Geist.
6. Repeat the basic grouping check in a default build and on Android. Expect
   the original tool-call count and original spacing there.

Run the automated desktop checks from `apps/zcode-gpui` with
`cargo test --locked --features godex-preview transcript::noise_free`.
