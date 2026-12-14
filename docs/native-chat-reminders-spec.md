# Native chat reminders

## Product rules

Native chat exposes one-shot desktop reminders through `ReminderCreate`, `ReminderList`, `ReminderUpdate`, and `ReminderDelete`. A reminder contains a short title, a message, and a delay measured from the current desktop clock. It is scoped to the current native conversation and its workspace. The reminder text is shown in that conversation when due. It is never submitted to an agent, executed as a task, or granted future permissions.

Reminders live only in the current GPUI process. They are lost when the app exits, the conversation is removed, or the process restarts. No remote or cross-workspace reminder access is allowed. List/update/delete address IDs returned by create/list. Unknown IDs fail explicitly.

## Ownership and ordering

`native_threads` is the sole in-memory owner, indexed by native session ID. Each record also captures the workspace path at admission. Creation validates the active native session and call workspace, stores the reminder, then starts its timer. On timer completion the UI thread rechecks session, workspace, and reminder ID before adding a transcript notice and removing the one-shot record. Update replaces the record and reschedules it if the delay changes. Delete removes it, making any already-waiting timer inert. CRUD replies are sent only after the owner has committed the change.

```text
tool call -> native_threads owner validates sid/workspace -> commit record -> reply
                                                         -> GPUI timer -> recheck id/sid/workspace -> transcript notice
update/delete -> owner changes record -> old timer recheck fails
```

## Acceptance scenarios

- Create returns an ID and due time; only that conversation/workspace can list it.
- When due while the app remains open, a reminder notice appears in that conversation and the one-shot reminder disappears from the list.
- Updating a reminder changes its title/message/delay and invalidates its old timer.
- Deleting a reminder prevents a pending timer from producing a notice.
- Calls with a mismatched workspace, unknown ID, malformed input, or non-native session fail without changing state.
- No reminder invokes the agent, runs shell/code, or requests future permission.
- Restarting the process loses reminders, as documented.
