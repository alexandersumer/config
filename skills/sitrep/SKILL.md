---
name: sitrep
description: Give a short, evidence-based status update on an active engineering effort. Use when asked for a sitrep, what's done or left, what's blocking closure, or whether to act or wait.
---

## Establish where things stand

- Use the named effort or the active task. Recover the agreed deliverables and completion gates from the request and relevant ticket, plan, or handoff. Ask which effort only if multiple targets are plausible.
- Check current primary evidence that could change the answer. Use the diff or remote commit for implementation and actual acceptance results for end-to-end proof. Match evidence to the applicable revision, environment, and scenario. Resolve conflicts where possible and name consequential gaps.
- **Implemented** measures how much of the agreed change exists and is ready for review. Review, merge, and rollout are distinct milestones. State their actual state when it affects delivery.
- **Proven end to end** measures how much of the agreed acceptance behavior has passed through the real workflow in the required environment. Use passing results. A merge, green CI, or local run counts only for the requirement it directly proves.

## Put a percentage on both tracks

- Recover the full scope before calculating. Divide confirmed completed items by all required items, including pending, failed, blocked, and unverified work. Count comparable items or use agreed weights. For end-to-end proof, count only confirmed passing acceptance checks. Sample size, elapsed time, and rollout coverage alone cannot establish acceptance progress.
- Use a whole percentage when the full scope and counting basis are known. Keep rounded partial progress between 1% and 99%. When scope or weighting is uncertain, use the narrowest percentage range the evidence supports and name the gap. Use 0–100% only when neither bound can be tightened. For a track explicitly outside the agreed scope, use “100% (nothing required)” to show it has no open requirements.
- Before replying, check both labels for a numeric percentage or range. Replace vague progress phrases such as “in part” with the supported figure. Give the basis briefly when it helps, such as “3 of 4 staging checks passed.”

## Find the next move

- Choose the action that will do the most to close the work now. Clear the blocker, advance a required step, or move independent work forward while a dependency is pending. Name the exact dependency and who can clear it when known. Wait only when nothing useful can advance, and name the event that should trigger another check.
- For a status request, use available read-only checks to settle open facts. When the user has authorized delivery work, take useful in-scope actions and verify the result before reporting. Bring the user only the decisions, access, and actions that actually require them.

## Reply in exactly four bullets

- **Implemented <percentage or percentage range>.** <What is built and its delivery state if relevant.>
- **Proven end to end <percentage or percentage range>.** <What worked and where it was verified.>
- **Still needed.** <The outstanding requirements and any blocker, or “Nothing.”>
- **Next move.** <Concrete action and owner, the event to wait for, or “Done” if all required gates passed.>

Keep the labels and order. Use one short sentence after each label and at most 80 words total. Use plain language. Skip em dashes, headings, preamble, nested bullets, and sign-off. Put each fact where it helps most and say it once. Add up to two source links at the ends of the relevant bullets when they help someone act or verify the result.
