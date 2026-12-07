# Storage retention, database compaction and model-io pruning (GCode, 2026-12-07)

Status: implemented 2026-12-07 (fork CLI + GPUI); revised the same day after review (admission
before the reference scan, maintenance lease with heartbeat, presence heartbeat, subagent records,
compaction checkpoint checks, GPUI compaction hardening). Revised again 2026-12-08 after the second
review: one up-front reference scan plus a write log, then short per-chunk deletion windows
(migration 0027), resume-only runs when both rules are Off, presence liveness by process only, a
process-identity-checked GPUI compaction marker. Revised a third time 2026-12-08 after the third
review: the reference log is lease-checked and cleared when stale, dead presence rows are swept
before retention and compaction, GPUI stops backends gracefully (stdin EOF, then kill), upsert-aware
insert guards (migration 0028), busy-safe reads. Owner decisions: the user, 2026-12-07.

## 1. Background

Measured on the user's machine on 2026-12-07:

| Item                                  | Size / count                                                             |
| ------------------------------------- | ------------------------------------------------------------------------ |
| `~/.zcode/cli/db/db.sqlite`           | 11.7 GB, WAL, `auto_vacuum = 0`, freelist 0                              |
| sessions since 2026-08                | 5,783, of which 4,903 have `parent_id` (subagents)                       |
| `part` table                          | 8.7 GB: tool 6.0, reasoning 0.9, text 0.6; subagent sessions hold 5.2 GB |
| `~/.zcode/cli/debug/model-io-*.jsonl` | 1.3 GB (29 files)                                                        |
| free disk                             | 31 GB                                                                    |

Nothing ever deleted rows except the user-initiated permanent deletion
(`v4/storage/sessionData/deletionExecute`) and project data deletion
(`v4/storage/sessionData/purge`), and nothing shrank the file (`session-persistence.md`
"彻底删除": `auto_vacuum = none`). The development model-io directory had no cap at all
(the production `rollout` directory already keeps 3 session files, `runner-debug.ts`
`rotateModelIOFiles`).

## 2. Product rules

### 2.1 Retention policy (GPUI Settings › Storage)

| Setting              | Choices                       | Default |
| -------------------- | ----------------------------- | ------- |
| Subagent transcripts | 7 / 14 / 30 / 90 days, Off    | 14 days |
| Tasks                | 30 / 90 / 180 / 365 days, Off | 90 days |

Persisted GPUI-only in `gpui_settings.json` as `gpuiStorageRetention`
(`{"subagentDays": "14", "taskDays": "90"}`, each a day count or `"off"`; an absent or unknown
value means the default). GPUI owns the preference; the CLI receives the effective values as
command arguments and stores nothing about them.

### 2.2 Trees and idle time

- A **tree** is a session plus its owned descendants, exactly as `listOwnedSessionTrees` expands
  them: `parent_id` with `task_type ∈ {selection_side_chat, workflow_child, subagent_child,
nested_workflow_child}` plus `session_task_link` children. Forks are independent tasks.
- A **task tree** is rooted at a session that is not an owned child of an existing session
  (user tasks, forks, workflow parents, and orphans whose parent no longer exists).
- A **subagent subtree** is rooted at a `subagent_child` session inside a kept tree (nested
  Explore children are part of it).
- **Activity of a session** = `max(time_created, time_updated, time_deleted, latest
message.time_created)`, every term wrapped in `coalesce(…, 0)` (SQLite's scalar `max()` returns
  NULL as soon as one argument is NULL). Message and part writes do bump `time_updated`
  (`repositories/messages.ts` `saveMessage`/`savePart` and `session-entries.ts` call
  `touchSession`, which keeps the larger value); the newest message creation time is still read
  (through `message_session_time_created_id_idx`) as a guard for rows written by older builds or
  imports with a stale `time_updated`.
- **Unknown activity is protected**: a session whose activity comes out `≤ 0` or not finite
  (all timestamps NULL/0, corrupt values) makes its whole root tree ineligible, both in planning
  and in the admission re-check. Retention never deletes data whose age it cannot establish.
- **Idle time of a tree** = now − max activity over every session in the tree.

### 2.3 What is purged

Per run, with `taskCutoff = now − taskDays` and `subagentCutoff = now − subagentDays`:

1. A task tree whose tree activity is older than `taskCutoff` is purged whole (root and all its
   subagents, workflow children and side chats). An orphaned `subagent_child` root uses
   `subagentCutoff` instead.
2. Otherwise, walking the kept tree top-down, every `subagent_child` subtree whose own subtree
   activity is older than `subagentCutoff` is purged; its parent task stays.
3. Soft-deleted sessions (`time_deleted` set) follow the same rule with `time_deleted` counted as
   activity: a soft-deleted task is purged once its deletion _and_ its last activity are older
   than the cutoff of its kind.
4. Trees left `deleting` by an interrupted earlier **retention** run (`session_purge.state =
'deleting'` and `operation_id LIKE 'retention:%'`) are finished, whatever their age. Receipts
   of a user-initiated permanent deletion (`deletionExecute`, other operation ids) are never
   touched: that flow owns its own recovery. A resumed tree with a live runtime presence on any
   of its sessions is left for a later run (`kept.inUse`). Resumed trees are reported like new
   ones: a task root goes into `deletedTaskIds`/`deletedTasks`, a `subagent_child` root into
   `deletedSubagents`; `resumed` counts them in addition.

Off means the rule is skipped. Both Off selects no new trees, but a run still finishes trees left
`deleting` by an interrupted retention run (§2.3.4): GPUI keeps launching the auto run and the CLI
reports `skipped/disabled` only when there is nothing to finish. Leaving such receipts would hide
those tasks from every list and freeze them for writes indefinitely.

### 2.4 What is never purged

Evaluated on the whole **root** tree that contains the candidate, so a subagent of a task that is
open anywhere is also kept:

- any session with a **live** `session_runtime_presence` row (any backend, any CLI; this is how
  "running" and "loaded in some process" are known across processes). A row is live when its
  `process_id` is a positive integer of a **running process**. `heartbeat_at` is recorded but
  does not decide liveness: a laptop that slept for an hour has stale heartbeats on every row of
  a process that is still alive, and treating those as dead would purge (or, in
  `inspectSessionDeletion`, drop the presence of) sessions that are open. Checking the identity
  of a pid (its OS start time) is not possible from Bun/Node without native code on Windows, so a
  pid that is alive counts as live even when the OS reused it after a crash: the safe side, at the
  cost of keeping that session until the reusing process exits (§9). Every store re-upserts
  each of its registered sessions once a minute (`insert … on conflict(session_id, owner_id) do
update`, primary-key lookups), so a row another process removed is restored. A presence row is
  deleted by anyone other than its owner only when its pid is invalid or not running.
  `inspectSessionDeletion` uses the same rule. Rows are also removed by:
  - their owner's `store.close()` (normal exit). GPUI stops a backend gracefully: it closes the
    child's stdin (the CLI's protocol transport treats EOF as shutdown and runs its cleanup,
    which closes the store), waits up to 1.5 s for the process to exit, and only then kills the
    process tree (job object / SIGKILL). This applies to idle unload, compaction unload, restart
    and app quit (at quit all backends share one 1.5 s budget);
  - a **sweep** at the start of every retention run and every compaction, inside a short
    `begin immediate` transaction with the maintenance lease asserted: every row whose pid is
    invalid or not running is deleted (§3);
  - the row deletion of a purged tree (`deleteSessionRows` deletes the presence rows of the
    purged ids with the other rows, in the same transaction).
- pending work: an `admitted` `session_input` or an `active` `session_target` (goal);
- sessions named by the host in `excludeSessionIds` (pins). GPUI has no task pinning (pins live
  in the Electron Host `tasks-index`, which GPUI does not run), so GPUI passes none; the
  parameter exists for a host that does;
- anything whose activity is newer than the cutoff, or unknown (§2.2), at **admission** time
  (re-checked inside the write transaction, see §4); unknown activity anywhere in the candidate's
  **root** tree also blocks it, as in planning;
- a tree whose membership at admission differs from the planned tree (a child was added or
  re-linked after planning): `kept.changed`;
- trees already holding a `session_purge` receipt from another operation (other than resuming
  retention `deleting` ones as in §2.3.4).

### 2.5 Deletion semantics (same path as permanent deletion)

Retention reuses the permanent-deletion bookkeeping. Two constraints shape the order:

- the artifact reference scan must not miss a reference written by a kept session while the run
  is in progress (review 1, P0-1), and
- trees must not sit in `deleting` for long or in large numbers (review 2, P1-1): every
  `deleting` receipt is hidden from lists and frozen for writes, and every write that carries an
  artifact URI is checked against all `deleting` receipts by the guard triggers.

So the run scans **once, before admitting anything**, records every write that could add a
reference while it runs, and then deletes in short chunks:

1. **Start the reference log** (one short `begin immediate`): assert the maintenance lease
   inside the transaction (a run whose lease was taken over stops with `lease-lost` and touches
   nothing), clear any leftover `session_purge_scan`/`session_purge_reference_log` rows (only the
   lease holder may own them, so leftovers belong to a dead or superseded run), insert
   `session_purge_scan(run_id)`. From this commit on, the `session_purge_log_*` AFTER
   triggers (migration 0027) record `(table, rowid)` of every insert, and every update of a
   reference column, whose new value contains `zcode-artifact://`. While no run is active the
   trigger condition is one lookup in an empty table, so normal writes are unaffected.
2. **Plan** (§2.2–§2.4) and **one reference scan** over all candidate and resumed sessions, in
   `rowid` chunks (§4). Nothing is admitted yet, so a scan failure (busy past its retries) ends
   the run with `failed/busy` and leaves no receipt behind.
3. **Per chunk of ≤ 20 trees** (resumed trees first, then candidates, oldest first):
   1. **Admit** the chunk (one `begin immediate`): assert and refresh the maintenance lease,
      re-check §2.4, the cutoff, unknown activity on the whole root tree and the tree
      membership, insert `session_purge` rows (`state = 'deleting'`,
      `operation_id = retention:<runId>`, `retained_artifacts = '[]'`, workspace; the real list
      is written in step 3, and a resumed receipt is always scanned again). From this
      commit on, the guard triggers reject writes to those sessions and any write that
      **adds** a reference to them (below).
   2. **Drain the log** (one `begin immediate`): read every logged row again, add the
      references it holds now to the scan result, delete the log entries. Every write since
      step 1 is either in the log (it committed before this transaction) or was checked by the
      guard triggers (it came after the admission commit), so the scan result is complete for
      this chunk. A row written again later is logged again and read at the next drain.
   3. **Retained list → files → rows**: write the chunk's `retained_artifacts` into the receipts
      (lease asserted), remove files (`SessionDataFilesPort.removeSession(id, retainedArtifactIds)`
      for every session, `cli/{artifacts,exec,agents,sessions}/<sid>`,
      `cli/{debug,rollout}/model-io-<sid>.jsonl`; for a subagent subtree whose parent is kept,
      `removeSubagentRecord(parentId, childId)`, §2.7), then delete the rows in one transaction
      (`input_history`, `dwf_run`, `workflow_run` explicitly, the rest by cascade) and mark the
      receipts `deleted`. Only trees whose files were removed are completed.
4. **Stop the log** (one `begin immediate`): delete this run's own `session_purge_scan` row
   only. The log rows are cleared only when no `session_purge_scan` row is left **and** this run
   still holds the lease; a superseded run that wakes up late can never delete or disable the
   log of the run that took over. A run is `clean` (and records `retention-last-run`) only if
   this stop succeeded.

A stale log (a crash between steps 1 and 4 leaves `session_purge_scan` non-empty, so every
URI-carrying write keeps being logged) is cleared by `clearStaleReferenceLogIfIdle`: in one
`begin immediate`, if `session_purge_scan` has rows and no live lease exists, delete the scan rows
and the log. Retention calls it before returning `skipped/disabled` or `skipped/recent`;
compaction clears both tables after acquiring its lease (no retention can be running then).
A running retention clears them itself in step 1.

Why not the alternatives: admitting everything before one scan (round 1) kept thousands of trees
`deleting` for the whole scan (minutes) and made every URI write cost O(thousands); scanning per
chunk would read the 8.7 GB `part` table once per chunk; a `rowid` watermark rescan misses
**updates** of old rows (`part.data` is rewritten while a turn streams), which the log catches.
The deletion window of a chunk is now two short transactions plus its file removals.

Guard triggers (migration 0027 rewrites the 0025 `session_purge_reference_*` triggers):

- They short-circuit on `new.<col> is not null and instr(new.<col>, 'zcode-artifact://') > 0`
  before looking at `session_purge`, and that lookup uses the partial index
  `session_purge_deleting_idx on session_purge(session_id) where state = 'deleting'`, so it only
  visits the current chunk's receipts (plus resumed or stuck ones).
- On **insert**, a value that **adds** a reference to a `deleting` session's artifact is
  rejected (`session-data.deleting`). SQLite runs `BEFORE INSERT` triggers before `ON CONFLICT`
  resolution, so the repositories' upserts (`savePart`, `saveMessage`, `saveSessionEntry`,
  `saveSessionInput`, `createSession`, workflow journal upserts) pass through the insert guard
  even when they end up updating. Migration 0028 makes the insert guard compare the occurrence
  count in `new.<col>` with the largest count in the existing rows that the insert could
  conflict with (same `id`, or the same value of the table's other unique key:
  `dwf_node`/`dwf_actor` `(run_id, site_id, ordinal)`, `dwf_event`/`workflow_event`
  `(run_id, sequence)`, `workflow_activity` `(run_id, call_path, attempt)` and
  `child_session_id`), `0` for a new row. A real new row with a reference is still rejected; an
  upsert that rewrites a row already holding the reference passes, exactly like an update.
- On **update**, only a value that **adds** a reference is rejected: the number of
  `zcode-artifact://<sid>/` occurrences in `new.<col>` is larger than in `old.<col>`. A kept
  session that already referenced a candidate's artifact can keep writing that row (for example
  a streaming part updated in place); that artifact was found by the scan or the log and stays
  retained.

A crash leaves `deleting` receipts of at most the current chunk; the next run finishes them
(§2.3.4), with a new scan (a stored list is unioned with the new scan; `null` written by
earlier builds or an unreadable value counts as empty). A crash also leaves the log enabled until
the next run or `clearStaleReferenceLogIfIdle` clears it; meanwhile the log only grows by
distinct `(table, rowid)` pairs whose new value contains an artifact URI. Receipts are tombstones
and stay, so stale `create`/`upsert` cannot resurrect an ID.

Artifacts: a `zcode-artifact://<target>/<artifactId>` URI held by a session **outside the purged
tree** (any other non-soft-deleted session, in the same tables `inspectSessionDeletion` checks)
keeps that one artifact file; everything else of the tree is deleted. References between two
trees purged in the same run also keep the file (conservative: one of them may still fail and
stay).

Failures are per tree: an admission error (busy past the retry) marks that chunk's candidates
`failed`; a drain or retained-list error marks the chunk's admitted trees `failed` and leaves
them `deleting` with no files touched; a file error marks only that tree; a rows-transaction
error marks only the trees whose files were already removed. A lost lease stops the run
(`status: "failed", reason: "lease-lost"`). `retention-last-run` (the 20 h interval) is recorded
only when a run finished with no failure and no `retention:` receipt left `deleting`; otherwise
the next GPUI start runs again, and a run that finds interrupted receipts ignores the interval.
The run's preliminary reads (`countUnfinishedRetention`, interrupted receipts, planning facts)
retry on `SQLITE_BUSY` with the scan's backoff; if they stay busy the run reports
`failed/busy` (exit 0) instead of crashing with exit 1.

### 2.6 After a purge (task list consistency)

- GPUI's sidebar shows each workspace backend's `sessions-index` (seeded once per backend
  process, `v4-gateway.ts` `ensureIndexPublisherExclusive`) plus `gpui_sidebar_cache.json` for
  workspaces whose backend has not sent its list. Both would keep a purged task.
- The retention report lists the purged **task** root IDs. GPUI then (a) removes them from every
  workspace list, open conversation and the sidebar cache, and (b) sends
  `v4/storage/sessionData/forget` with those IDs to every started backend, which calls the same
  `forgetIndexedSession` the purge paths use. Subagent IDs are not in any `sessions-index`.
- `forgetIndexedSession` also records the ID in the gateway (a set of forgotten IDs, kept for
  the backend's lifetime; IDs are never reused because the receipt tombstone blocks re-insert).
  A `sessions-index` publisher created later (first subscribe of another workspace, or one that
  was being built while `forget` arrived) drops those IDs from its seed before it is published,
  and so does every later re-merge of stored summaries.
- `forget` requests carry at most 500 IDs each (the protocol accepts far more, but one huge
  request would hold a backend's event loop). A failed request is logged with its workspace and
  error (method-not-found from an older CLI included), never silently dropped. A workspace whose
  backend is still starting (`pumping && !started`) gets the IDs queued; they are sent as soon as
  it reports started, because its first `sessions-index` snapshot may come from a seed taken
  before the purge.
- GPUI also drops per-session UI state of the purged tasks: `session_drafts`,
  `draft_submission_overrides` and `recovered_attachments` entries keyed by those IDs.
- When the open task is purged, GPUI does what deleting it from the sidebar does
  (`msg_actions.rs` `remove_session`): it lands on a new-chat draft in the same project, the
  composer intent goes back to Send (also when an Edit/Rename intent targets a purged ID), the
  project's draft text is restored, and a held queue confirmation for a purged ID is dropped. A
  send parked while the agent wakes for a purged ID is given up ("the task was removed by
  storage cleanup") and its text goes to the project's new-chat draft, not to the purged task's
  draft slot. Removing a workspace also drops its queued `forget` IDs.
- The settings pane shows `failed/busy` as "Cleanup paused: the database was busy. It will
  retry on the next start."
- `listSessions` already excludes `session_purge` rows, so a backend started later never sees
  them.

### 2.7 Purged subagent while its parent task is kept

- The parent's agent tool card keeps its stored summary (parts are on the parent).
- `session/subagents` already skips children whose session row is gone
  (`server-operations.ts` `listSessionSubagents`), so the ended list simply omits them.
- **Open** on such a card subscribes `conversation/<child>`, which fails with
  `fault.subscribe.sessionNotFound`. GPUI treats that error for a child view as "transcript
  removed": no error banner, no workspace error status; the read-only child view shows
  "This subagent's transcript is no longer stored (removed by storage cleanup)." (localized,
  `i18n::label`) and the back button works as usual.
- The parent's subagent **record** lives outside the session directories, at
  `cli/agents/<parentSessionId>/<agentId>/` (`metadata.json`, `output.txt`, `task.output`; the
  child session is `metadata.childSessionId`). Purging the child first writes a `purged.json`
  tombstone `{agentId, childSessionId, purgedAt, reason: "storage-cleanup"}` (temp file +
  rename), then removes every other entry of the directory. A crash in between leaves a
  directory that is already treated as purged (the tombstone wins over a remaining
  `metadata.json`), and a rerun finds it by the tombstone's `childSessionId` and finishes it. (Nested records under `cli/agents/<childSessionId>/` go with the child's own
  session files.)
- The agent runtime reads that tombstone: `ListAgents` and the roster reminder no longer list the
  agent (no `metadata.json`), and `SendMessage` to it returns the tool error "Subagent `<id>`'s
  transcript was removed by storage cleanup; it can't be resumed. Start a new Agent instead."
  instead of trying to resume a session that no longer exists.

## 3. Owner and event order

One owner per concern:

| Concern                           | Owner                                                                                                                                     |
| --------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| retention preferences             | GPUI `Preferences` (`gpuiStorageRetention`)                                                                                               |
| when retention / compaction runs  | GPUI `AppState.storage` (one per app instance; GPUI is single-instance, `gpui_instance.port`)                                             |
| which rows/files are deleted      | CLI `storage-maintenance retention` one-shot process (adapters `cli-storage-maintenance`)                                                 |
| cross-process run exclusion       | DB maintenance lease `local_setting(global, storage, storage-maintenance, maintenance-lease)`, shared by retention and compaction         |
| "a compaction owns the DB" (GPUI) | GPUI marker `<data root>/gpui_storage_compaction.json` `{pid, startedAt, creation}` while its compaction child runs                       |
| session runtime presence          | each `SqliteSessionStore` for its own rows (reference-counted per session, re-upserted every minute); dead rows: the lease holder's sweep |
| reference log during a run        | the retention run holding the lease (`session_purge_scan`, `session_purge_reference_log`, migration 0027)                                 |
| task list projection              | each backend's `sessions-index`; GPUI only removes what the report names                                                                  |

**Maintenance lease** `{runId, kind: "retention"|"compaction", pid, startedAt, heartbeatAt,
staleAfterMs}`, taken with a `begin immediate` compare-and-set. It is free when absent, when its
`pid` is not a positive integer or not running, or when `now − heartbeatAt ≥ staleAfterMs`
(retention 10 min, refreshed by every admission/drain/receipt/rows transaction and at least every
30 s during the reference scan; compaction 6 h, since `VACUUM` is one statement that cannot
heartbeat). Retention asserts `runId` inside every write transaction and stops with
`lease-lost` if another run took over. Compaction takes the same lease before `VACUUM` and
reports `busy` while retention holds it; retention reports `skipped/running` while compaction
holds it. Only a clean retention release records `retention-last-run` (§2.5).

**Shared-home assumption.** Presence and the lease only exclude processes that use the same
database file. Every backend, terminal CLI and maintenance process of one user resolves
`storage.sessionDbPath` from the same home/data base (`ZCODE_DATA_BASE_DIR`), and
`workspace_id` partitions rows inside that one file, not files. A CLI pointed at another data
base has its own DB and needs no exclusion. Presence is registered for **every** materialized
session runtime: `createApp` registers its session whether or not it owns the store, the
protocol server registers in `materializeSessionRecord`; the store counts registrations per
session, so the row disappears only when the last owner in that process releases it (session
facade `close`, residency release, or `store.close()`).

Retention does **not** run inside an agent backend: `node:sqlite` is synchronous, and a full
reference scan plus thousands of deletes would stall that backend's event loop (its agents and
its protocol). A separate process keeps every agent responsive; SQLite's file locks and the
`session_runtime_presence` table are the cross-process contract it relies on.

```text
GPUI start ──(+90 s, settled)──► AppState.storage: auto retention due? (not yet run this app
                                   start, no compaction; runs even with both rules Off)
   │ spawn: <backend> storage-maintenance retention --subagent-days 14 --task-days 90
   │        --min-interval-hours 20            ("Clean up now": --force, no interval)
   ▼
CLI one-shot ── open store (migrations)
   │── count interrupted retention receipts (busy retry → failed/busy)
   │── both Off and none? → clear a stale log if no live lease; skipped/disabled (no lease taken)
   │── acquire maintenance lease (begin immediate CAS: free | holder pid invalid/dead |
   │    heartbeat stale; skip if last clean run < interval, unless interrupted receipts exist;
   │    "recent" → clear a stale log if no live lease)
   │── tx{assert lease, sweep presence rows whose pid is not running}
   │── tx{assert lease, start reference log}  (writes carrying artifact URIs are logged from here)
   │── collect retention 'deleting' receipts (skip trees with live presence)
   │── plan (read sessions, links, presence, pending work)
   │── ONE reference scan over candidate + resumed sessions (rowid chunks, busy retry/backoff,
   │    heartbeat every 30 s; nothing admitted yet)
   │── for each chunk of ≤20 trees (resumed first):
   │      tx{assert lease, re-check, insert 'deleting' receipts}   (triggers now guard them)
   │      tx{drain log: re-read logged rows, merge references}
   │      tx{store retained} ─► remove files (+ subagent record) ─► rows tx ─► progress ─► pause
   │── tx{delete own scan row; clear the log only if no scan row is left and the lease is ours}
   │── release lease; record last run only if the stop succeeded, no failure and no 'deleting'
   │    retention receipt is left
   │── report line {deletedTaskIds, counts, bytes}
   ▼
GPUI ── log report ── remove deletedTaskIds from lists, sidebar cache, drafts
     ├─ v4/storage/sessionData/forget {≤500 ids} ──► every started backend ── forgetIndexedSession
     └─ starting backends: queue ids, send when started
```

Compaction:

```text
Settings › Compact database. Blocked (button disabled, reason shown) while any maintenance job
runs, any agent is busy, a phone has a workspace open, a workspace has a pending RPC or browser
request, or a workspace backend is starting (`pumping && !started`).
   │ storage.compacting = true  ── spawn_workspace defers new backends while set
   │ remember each started backend's pid, unload it: close its stdin (the CLI shuts down and
   │ closes its store, removing its presence rows), kill its tree after at most 1.5 s
   │ background: wait until every remembered pid has exited (poll 100 ms, at most 15 s;
   │ a pid still running after that is left to the CLI's presence check → "busy")
   │ spawn: <backend> storage-maintenance compact ── right after spawn, on the spawning
   │        thread, write the GPUI marker {pid, startedAt, creation = OS process start time}
   ▼
CLI one-shot ── db file missing or 0 bytes? → "failed" (never opens, so no empty DB is created
            │   from a stray -wal)
            ── acquire maintenance lease (kind compaction); held by retention → "busy"
            ── tx{assert lease, sweep dead presence rows, clear a stale reference log}
            ── live foreign presence? → "busy" (rows of sessions that no longer exist or hold a
               purge receipt are ignored: they cannot be written, and a reused pid on such a
               row must not block compaction forever)
            ── wal_checkpoint(TRUNCATE): busy ≠ 0 → "busy" (no VACUUM)
            ── disk check on the checkpointed sizes (§5) → "insufficient-disk"
            ── VACUUM (busy_timeout 2 s; SQLITE_BUSY → "busy")
            ── wal_checkpoint(TRUNCATE): busy ≠ 0 → "incomplete" (compacted pages still in WAL)
            ── release lease ── report {before, after, status}
   ▼
GPUI ── Finished (or the worker ended without one: synthesized failure) ── remove marker
     ── storage.compacting = false ── respawn every workspace it unloaded and deferred ones
```

Detached compaction: the CLI child is not tied to GPUI's lifetime. If GPUI exits or crashes
mid-`VACUUM`, the next GPUI start reads the marker; while its process is running and the marker
is younger than 6 h (a `startedAt` more than 60 s in the future is rejected: a clock change
must not make a marker immortal), GPUI starts no backend, shows every local workspace as "compacting the
database…", polls every 2 s (re-checking both the process and the 6 h age in the loop), and
starts them when the process has exited or the marker expired (then deletes the marker). The
process counts as running only when it is the same process: its pid is not GPUI's own, it has
not exited (Linux/Android: not a zombie, `/proc/<pid>/stat` state `Z`/`X`), and its OS start
time equals the recorded `creation` (Windows `GetProcessTimes`, Linux/Android `/proc/<pid>/stat`
field 22; macOS has no cheap equivalent and relies on the 6 h age). A marker naming any other
process is deleted. The marker is written by the spawning thread right after reading the
child's creation time, before the job's events reach the UI thread, so a GPUI crash in between
cannot leave a running compaction without a marker. While an external compaction is live the
Storage pane disables "Clean up now", "Compact" and "Refresh". CLIs outside GPUI are excluded by
the DB lease
and by SQLite's lock (a backend that opens the DB mid-`VACUUM` waits its busy timeout).

Idempotency and stale results: retention is idempotent per tree (receipts + `rm force`); a
second concurrent run is refused by the lease (`status: "skipped", reason: "running"`). GPUI
keeps one flight per kind and ignores a report whose flight it no longer owns. A job whose
worker thread ends without a `Finished` event (panic, closed channel) is finished by GPUI with
an error, so `compacting` never sticks and paused workspaces are resumed.

## 4. Batching and performance

- Planning reads `session` with one indexed `max(message.time_created)` per session (5,783
  rows on the measured DB), `session_task_link`, presence and pending work: milliseconds.
- The reference scan runs once per run, per source table in `rowid` ranges of 5,000 starting at
  `min(rowid)` (rows deleted long ago leave a high starting rowid) with a
  pause between statements, so no single statement or read transaction spans the 8.7 GB `part`
  table and WAL checkpoints in the backends can proceed. A range that fails with
  `SQLITE_BUSY`/`SQLITE_LOCKED` is retried with backoff (100 ms doubling, 6 attempts, about
  6 s); past that the run stops with `failed/busy` before admitting anything.
- Chunks of at most 20 trees: per chunk four short write transactions (admission, log drain,
  retained list, rows) with file removal between the last two and a 25 ms pause after, so
  backends' writers get the lock. At most one chunk (plus receipts a crash left behind) is
  `deleting` at a time. A transaction whose `begin immediate` stays busy past the 5 s busy
  timeout is retried once and otherwise reported as `failed: busy`; the next run picks it up
  (an admitted tree as a resumed receipt, an unadmitted one as a fresh candidate).
- Guard-trigger cost: a write whose reference columns contain no `zcode-artifact://` pays one
  `instr`; one that does pays an index-range walk over the `deleting` receipts (≤ one chunk);
  the log trigger pays one lookup in `session_purge_scan` (empty outside runs).
- Oldest trees go first, so an interrupted run frees the most stale data.
- Each batch prints a progress line; the CLI logs one `info` line per run
  (`storage.retention.completed`: trees, sessions, file bytes, freelist bytes, duration) and one
  per compaction (`storage.compaction.completed`).
- The auto run starts 90 s after GPUI start, never blocks startup, and is skipped when the last
  successful run is younger than 20 h.

Rows deleted do not shrink the file; their pages go to the freelist. The report includes
`reclaimableBytes = freelist_count × page_size` so Settings can offer compaction.

## 5. Compaction strategy

- **In-place `VACUUM`**, not `VACUUM INTO` + swap. `VACUUM` is one SQLite transaction: a crash
  or a refusal leaves the original intact, WAL/SHM stay consistent, and no file handle has to be
  renamed. A swap would need every process (backends, a terminal CLI, Electron) to close the
  file, a non-atomic rename on Windows (open files cannot be replaced), and the `-wal`/`-shm`
  sidecars to be dropped exactly once; a backend opening the DB between copy and rename would
  lose writes.
- Space: `VACUUM` writes a temporary copy of the live pages (temp directory) and, in WAL mode,
  the new pages into the WAL before the checkpoint. The check runs **after** the first
  `wal_checkpoint(TRUNCATE)` succeeded, so the WAL is empty and the DB file size is the real
  size. Required free space: on the DB volume `max(db file size, 2 × live bytes) + 64 MB`, on the
  temp volume `live bytes + 64 MB`. On failure the report names the failing volume
  (`volume: "database"|"temp"`) with **that volume's** `requiredBytes` and `diskFreeBytes`
  (the database volume is reported first when both fail).
- Checkpoints: `pragma wal_checkpoint(TRUNCATE)` reports `{busy, log, checkpointed}` instead of
  throwing. A non-zero `busy` before `VACUUM` (a reader or writer in another connection) means
  `busy` without vacuuming. A non-zero `busy` after `VACUUM` means `incomplete`: the database is
  compacted but the WAL could not be truncated yet, so the file sizes have not dropped; the next
  checkpoint of any connection finishes it.
- Exclusivity: GPUI refuses while anything in §3's blocker list holds, unloads all its backends,
  waits for their processes to exit and defers new ones; the CLI holds the maintenance lease,
  refuses when a live process still has a session runtime registered, and a 2 s busy timeout
  turns any other active writer into `busy` ("try again") instead of a hang.
- Never on startup, never automatic, never while retention runs (and vice versa; enforced by the
  shared maintenance lease, not only by GPUI).
- No byte-level progress exists for `VACUUM`; Settings shows an indeterminate "Compacting…
  agents are paused" state, then before → after sizes. The button is disabled while anything
  runs, while an agent is busy, and when the last stats show nothing reclaimable.
- `stats` and `compact` look at the **main DB file only** to decide whether a database exists:
  missing or 0 bytes means `stats` reports zeros and `compact` reports `failed`, and neither opens
  it (opening would create an empty DB next to a stray `-wal`). `beforeBytes` still counts DB +
  WAL.

## 6. model-io debug logs

- `cli/debug` (development) is pruned at process startup to the **3 newest session files** by
  mtime, the same count and order as the production rotation. `cli/rollout` gets the same
  startup pass (it is already rotated on write).
- `model-io-no-session.jsonl` is not a session file: it is kept and does not count toward the 3.
  It is already bounded by the per-file reset cap (256 MB development, 64 MB production), so
  trimming it would add a second size rule for no gain. The on-write rotation uses the same
  selection rule, so it no longer evicts `no-session` either.
- Development keeps no on-write rotation: several agents and subagents write concurrently and a
  3-file cap would evict files that are still being appended to.
- The production on-write rotation runs only when the file about to be created is a session
  file; creating `model-io-no-session.jsonl` never evicts anything.
- Each backend schedules the pass once per process, 30 s after its first app is created; the
  pass is idempotent (`rm force`), so N backends racing is harmless.
- The startup pass never deletes:
  - anything while full model-io retention is on (`modelIoFullRetentionEnabled`, the user's
    explicit diagnostic mode; checked when the pass runs, so turning it on within the 30 s
    counts);
  - a file modified in the last 10 minutes (another process may be appending to it);
  - the file of a session with a live `session_runtime_presence` row (§2.4) in the session DB.
    Protected files still count toward the 3 kept, so the pass may keep more than 3.

## 7. Interfaces

- CLI one-shot command (precedent: `storage-migrate`), NDJSON on stdout, exit 0 on any reported
  status, 1 on usage or open errors:
  - `storage-maintenance stats` → `{kind:"stats", dbPath, dbBytes, walBytes, pageSize,
liveBytes, reclaimableBytes, diskFreeBytes}`
  - `storage-maintenance retention --subagent-days <n|off> --task-days <n|off>
[--min-interval-hours <h>] [--force] [--exclude <id>]…` → `{kind:"progress", done, total,
deletedTrees}`… then `{kind:"retention", status: "completed"|"skipped"|"failed",
reason?: "disabled"|"running"|"recent"|"lease-lost", …}`
  - `storage-maintenance compact` → `{kind:"compaction", status:
"compacted"|"incomplete"|"busy"|"insufficient-disk"|"failed", beforeBytes, afterBytes,
requiredBytes?, diskFreeBytes?, volume?, message?}`
- Protocol: `v4/storage/sessionData/forget` `{sessionIds: string[]}` → `{forgotten: number}`.
  GPUI sends ≤ 500 IDs per request and logs failures; older CLIs answer method-not-found, which
  is logged and otherwise harmless (the rows are already gone in the DB).
- `SessionDataFilesPort.removeSubagentRecord(parentSessionId, childSessionId)` → bytes removed;
  writes the `purged.json` tombstone (§2.7).
- Migration `0026_session_runtime_presence_heartbeat`: `session_runtime_presence.heartbeat_at
integer` (nullable; older builds keep inserting without it).
- Migration `0027_session_purge_bounded_guards`: partial index `session_purge_deleting_idx`;
  the 44 `session_purge_reference_*` triggers recreated with the URI short-circuit and the
  update-adds-a-reference rule; tables `session_purge_scan(run_id primary key, started_at)` and
  `session_purge_reference_log(table_name, row_id, primary key(table_name, row_id))` without rowid;
  `session_purge_log_<table>_{insert,update}` AFTER triggers on the reference source tables.
  Every statement is idempotent. 0025's repair path (structure present but 0025 unrecorded) ends
  by replaying the 0027 SQL, because 0025's original text would otherwise reinstall the old
  guards under an already-recorded 0027. It does not read the migration journal.
- Migration `0028_session_purge_upsert_guards`: the 22 `session_purge_reference_*_insert`
  triggers recreated with the conflict-aware count (§2.5). 0025's and 0027's repair paths replay
  0027 and 0028 in order, so a lost journal entry never reinstalls an older guard.
- Retention report `reason` adds `"busy"` (scan or preliminary reads busy past their retries,
  `status: "failed"`).

## 8. Acceptance scenarios (automated)

CLI (`apps/zcode-cli/packages/adapters/tests/storage-maintenance-*.test.ts`, temp DBs only):

1. Plan: task tree older than the task cutoff is purged whole; a recent task keeps its tree but
   its old subagent subtree is purged; a subagent with a recent nested child is kept; an orphan
   subagent uses the subagent cutoff; Off disables each rule.
2. Exclusions: live presence anywhere in the root tree, admitted input, active goal and host
   excludes keep the tree; a dead pid's presence does not.
3. Idle time is the tree maximum, including the newest message time and `time_deleted`; a
   session with NULL/0 timestamps protects its tree (planner and admission).
4. Soft-deleted trees older than the cutoff are purged.
5. Admission re-checks activity: a tree touched after planning is not purged; a tree that
   gained a child after planning is kept as `changed`.
6. Batching: 45 trees with batch size 20 make 3 batches and progress lines at 0, 20, 40 and 45
   (the first announces the total); receipts are
   `deleted`; files are gone; a referenced artifact file survives.
7. Interrupted retention `deleting` receipts are finished and their task roots are reported in
   `deletedTaskIds`; a manual `deletionExecute` receipt is left alone; a resumed tree with live
   presence is kept; with both rules Off they are still finished, and Off with nothing to finish
   reports `skipped/disabled`; `retention-last-run` is not recorded when a tree failed or the
   log could not be stopped. A log left by a crash during the scan is cleared by a later
   `skipped/disabled` or `skipped/recent` run and by compaction.
8. Lease: a second run while the lease is held reports `skipped/running`; a run inside the
   interval reports `skipped/recent`; `--force` ignores the interval; a dead or invalid-pid
   holder and a stale heartbeat are taken over; a run whose lease was taken over stops with
   `failed/lease-lost`; compaction reports `busy` while retention holds the lease.
9. References during a run: a kept session that inserts **or updates a row** to reference a
   candidate's artifact after the scan but before that chunk's admission keeps the file (log
   drain); after admission an insert is rejected and an update that adds a reference is
   rejected, while an update of a row that already held the reference succeeds. At most one
   chunk is `deleting` at a time. A writer with no artifact URI is never checked against
   receipts. The scan retries a busy range and fails the run cleanly when it stays busy, and so
   do the preliminary reads. The repository `savePart` upsert of a part that already holds the
   reference succeeds after admission. A superseded run waking after another run took the lease
   cannot clear or disable the new run's log, neither at start nor at stop.
10. Subagent record: purging a subagent of a kept task removes
    `agents/<parent>/<agentId>/{metadata.json,output.txt,task.output}` and leaves `purged.json`;
    the agent index skips it and `SendMessage` reports "removed by storage cleanup".
11. Presence: a row with a stale `heartbeat_at` whose process is alive still protects its
    tree and is not deleted by `inspectSessionDeletion`; a dead pid's row is deleted; the
    heartbeat re-inserts a row another process removed; registering the same session twice and
    releasing it once keeps the row. Retention and compaction sweep dead rows at start; a purged
    session's row is deleted with its rows; compaction ignores a live pid on a row whose session
    no longer exists or is purged.
12. Compaction: refuses with `busy` while another connection holds a write transaction, and while
    another connection holds an open **read** transaction (checkpoint busy, no `VACUUM`);
    refuses with `insufficient-disk` from an injected disk check, naming the failing volume with
    its own numbers for split DB/temp volumes; shrinks a DB with free pages; a stray `-wal`
    without a DB file reports `failed` and creates nothing.
13. model-io: keeps the 3 newest session files and `no-session`; skips everything when full
    retention is on; keeps recently modified files and files of live sessions.

GPUI (`cargo test --lib`): settings round-trip and defaults; `start_retention` with a
non-default policy builds `--subagent-days 7 --task-days off`; report application removes tasks
from lists, cache and drafts, chunks `forget` to ≤ 500 IDs and queues IDs for starting
workspaces; spawn is deferred while compacting and while an external compaction marker is live;
compaction blockers (phone, pending RPC, starting workspace); a job that ends without `Finished`
resumes paused workspaces; the marker rejects GPUI's own pid, a reused pid (creation time
mismatch) and an expired marker, also inside the watch loop; a purged open task lands on the
project draft with intent Send; auto retention launches with both rules Off; a future-dated
marker is rejected; the Storage buttons are disabled during an external compaction; unload
closes the backend's stdin and kills it only after the grace period; child subscribe
`sessionNotFound` marks the transcript missing without an error banner. Bootstrap:
`forgetIndexedSession` before a workspace's publisher exists keeps the ID out of its seed.

## 9. Not covered / limits

- Pins from the Electron Host `tasks-index` are not read; a host that pins must pass them.
- The reference scan reads the whole DB once per run; the 20 h interval bounds that cost.
- Presence liveness is "pid is running". Rows normally leave with their owner (`store.close()`,
  reached through GPUI's graceful stop). Rows of crashed or killed processes are removed by the
  sweep at the start of the next retention run or compaction, as long as the pid is not running
  then. If the OS reused the pid first, the row of a still-existing session stays and protects
  that session until the reusing process exits (never purged by mistake, only purged later);
  compaction ignores such a row when its session no longer exists or is purged, but a reused pid
  on a row of an existing session makes compaction report `busy` until that process exits.
- The update rule counts occurrences: an update that **replaces** one artifact reference of a
  `deleting` session with a different artifact of the same session (same count) is allowed, and
  that second artifact is not retained. This needs a kept session to rewrite a row to point at
  another file of a task idle past its cutoff within that task's chunk window (seconds); SQLite
  triggers cannot enumerate URIs (no CTEs in triggers) to close it exactly.
- A tree that is referenced by artifact URIs keeps only the referenced artifact files; those
  files stay on disk after the tree is gone (same as permanent deletion).
- Compaction of the measured 11.7 GB file was not run on the user's data.
