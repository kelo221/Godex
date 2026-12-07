# AntigravityUsage tool and the Agent quota guard (GCode fork)

Added 2026-12-05. Product rules: `docs/plans/2026-11-16-antigravity-acp-accounts-plan.md` §1 rule 9.

## Why

Antigravity (agy) plans have per-group quota: a 5-hour bucket and a weekly bucket, shared by all models in
the group (e.g. "Gemini Models", "Claude and GPT models"). A subagent on an `antigravity/*` model that
starts with an empty bucket fails after the spawn, and agents could not see when the quota would come back.

## Source of truth

`agy usage --json` (agy 1.5.22+), run with the env of the Antigravity account in use (`GEMINI_HOME` = its
profile). It is the official quota command and needs no token handling by GCode. Fields used:

```
command.data.groups[]: name, description ("Models within this group: A, B"),
  buckets[]: id, name, window ("5h" | "weekly"), remaining_fraction (0..1), reset_time (ISO; 1970 = unused)
```

Only accounts that use a Google login (`oauth-personal`, `oauth-business`) and are signed in are read.
Key-based accounts report "not available" (agy would answer for the shared Google login instead).

## Ownership

| State                     | Owner                                                    |
| ------------------------- | -------------------------------------------------------- |
| Quota snapshot (60 s TTL) | `AntigravityUsageReader` (bootstrap), in memory only     |
| Model → group mapping     | Reader: catalog model name matched in group description  |
| Block / warn decision     | `AntigravityUsagePort.check` (bootstrap), one rule below |
| Calling the check         | Subagent runner `launch()` before any lifecycle state    |

Core knows only the generic `AntigravityUsagePort` (contracts); it never runs agy.

```
Agent tool ─ launch() ─ checkModelQuota(profile) ─ runtime resolves child selection
                                                   └─ port.check(selection) ─ reader (cache | agy usage --json)
   exhausted → recoverable ToolExecutionFailed, nothing registered, no agent id
   low       → agent runs, output.quotaNotice
   ok / unknown / read failure → agent runs (a failed read never blocks)
```

## Rule

For the group that contains the selected model:

- **exhausted**: some bucket has `remaining_fraction <= 0`. The message names the bucket and the latest
  reset time among the empty buckets (that is when the model is usable again).
- **low**: the lowest bucket is under 10%. The note names it and its reset time.
- otherwise ok. A model that is in no group, or any read failure, gives "unknown" and does not block.

No retry, no model or account switch (plan rule 2, 8).

## AntigravityUsage tool

- Deferred (`shouldDefer`), read-only, no approval, registered whenever the port is present (main and
  subagent sessions).
- Input `{ refresh?: boolean }`; `refresh` bypasses the 60 s cache.
- Output: account label, check time, groups with models and buckets (percent left, reset time,
  relative time). Unused buckets show "unused" instead of the 1970 reset.

## Acceptance

1. `AntigravityUsage` lists both groups with percent and reset times; a second call within 60 s does not
   start agy.
2. A subagent on `antigravity/gemini-4-neon` with the Gemini weekly bucket at 0% fails before spawn with
   the reset time; no subagent row appears.
3. Same with 8% left: the agent runs and its result says "8% left, resets …".
4. agy missing, signed out, or a key-based account: the tool says why; the Agent call is not blocked.
