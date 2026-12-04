---
name: sitrep
description: Give a short, evidence-based status update on an active engineering effort. Use when asked for a sitrep, what's done or left, what's blocking closure, or whether to act or wait.
---

## Establish where things stand

- Use the named effort or the active task. Recover the agreed deliverables and completion gates from the request and relevant ticket, plan, or handoff. Ask which effort only if multiple targets are plausible.
- Check current primary evidence that could change the answer. Use the diff or remote commit for implementation and actual acceptance results for end-to-end proof. Match evidence to the applicable revision, environment, and scenario. Resolve conflicts where possible and name consequential gaps.
- **Implemented** measures how much of the agreed change exists and is ready for review. Review, merge, and rollout are distinct milestones. State their actual state when it affects delivery.
- **Proven end to end** measures how much of the agreed acceptance behavior has passed through the real workflow in the required environment. Use passing results. A merge, green CI, or local run counts only for the requirement it directly proves.
- For each track, divide confirmed progress by the full required scope using comparable items or agreed weights. Include pending, failed, and blocked work in the total. Round partial progress to 1–99%, reserve 100% for complete, and use 0% only when nothing in a known scope qualifies. Say “unknown” when a defensible percentage is unavailable and “out of scope” when the track is excluded.

## Find the next move

- Choose the action that will do the most to close the work now. Clear the blocker, advance a required step, or move independent work forward while a dependency is pending. Name the exact dependency and who can clear it when known. Wait only when nothing useful can advance, and name the event that should trigger another check.
- For a status request, use available read-only checks to settle open facts. When the user has authorized delivery work, take useful in-scope actions and verify the result before reporting. Bring the user only the decisions, access, and actions that actually require them.

## Reply in exactly four bullets

- **Implemented <percent or status>.** <What is built and its delivery state if relevant.>
- **Proven end to end <percent or status>.** <What worked and where it was verified.>
- **Still needed.** <The outstanding requirements and any blocker, or “Nothing.”>
- **Next move.** <Concrete action and owner, the event to wait for, or “Done” if all required gates passed.>

Keep the labels and order. Use one short sentence after each label and at most 80 words total. Use plain language. Skip em dashes, headings, preamble, nested bullets, and sign-off. Put each fact where it helps most and say it once. Add up to two source links at the ends of the relevant bullets when they help someone act or verify the result.
