---
name: sitrep
description: Give a short, evidence-based status update on an active engineering effort. Use when asked for a sitrep, what's done or left, what's blocking closure, or whether there's an action to take or it's time to wait.
---

A sitrep should answer what's done, what still needs proof, and what moves the work forward. Do the investigation before compressing the answer.

## Verify the current state

- Use the named effort or the active task. Recover its agreed scope and completion criteria from the request and the relevant ticket, plan, or handoff. Ask which effort only if context leaves multiple plausible targets.
- Check the latest primary evidence that can change the answer. Use the diff or remote commit and its checks for implementation, and the actual deployment and acceptance results for end-to-end verification. Match the evidence to the relevant revision, environment, and scenario. Investigate stale or conflicting claims until you can explain the gap or name what you couldn't verify.
- Account for every remaining completion gate before summarizing. Distinguish work someone can do now from a real dependency or a run that's already in progress. Identify independent work that can move while another gate is blocked. Keep evidence gathering read-only for a status-only request.

## Reply in up to four short bullets

- **Code** — Give implementation progress, what's ready, and any remaining code, review, or merge step that matters.
- **E2E** — Give end-to-end verification progress, where it was verified when that matters, and what still needs proof. A merge, green CI, or a local run only proves its own scope.
- **Blocked** — Name the dependency that prevents progress and who can clear it, if known. Omit this bullet when there is no blocker.
- **To close** — Lead with the next concrete action and who owns it, if known. If waiting is the only useful move, say what event to wait for and what to verify afterward. Call it done only when every required gate has evidence.

Show Code and E2E separately for engineering delivery, including when a track is unverified or out of scope. Use percentages when the scoped denominator is clear and the items are comparable. A count such as “3 of 4 checks passed” is often clearer. If scope or evidence is incomplete, name the gap without guessing. Use plain language, skip the preamble, and link the one or two sources that help the reader act or verify a consequential claim.
