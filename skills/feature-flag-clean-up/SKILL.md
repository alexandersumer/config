---
name: feature-flag-clean-up
description: Retire a fully rolled-out feature flag by keeping the replacement behavior and removing the legacy path. Use when the user asks to remove, inline, or retire a feature flag or toggle.
---

## Proof policy

Reuse proof only when it is visible, same-scope, after the last relevant edit, and not invalidated by touched files, config, dependencies, fixtures, generated output, runtime state, or environment. Otherwise run the narrowest check that proves the claim, artifact, or behavior; broaden only when risk or policy requires it. Final reports must separate reused proof, new commands, and checks not run.

Remove the flag named in `$ARGUMENTS` or the conversation. Keep the rolled-out replacement and remove the legacy behavior made unreachable by the rollout.

Search for the full key, enum, constant, and generated names, aliases, and string variants across production code, tests, config, docs, and fixtures. Do not stop at the first conditional.

Before editing, identify the intended replacement from the rollout decision or change history. Trace each flag check to see which value selects the replacement, including inverted checks and kill switches. Confirm that the rollout selects the replacement across affected environments and cohorts using effective flag settings or explicit rollout confirmation. Account for targeting and overrides. Count defaults only where they determine the effective value. Ask before editing if the evidence is incomplete or conflicts, or if any affected scope still gets legacy behavior because of the flag.

Identify an observable result that distinguishes the replacement from the legacy path. Simplify each check using the value that selects the replacement. Preserve independent conditions and fallbacks. Remove code and fixtures made unused by the cleanup. Keep test coverage for behavior that remains reachable and remove tests that cover only retired behavior.

After removal, verify that result through the normal entry point and repeat the reference search. Leave archiving remote flag definitions to the user and say so.

Final:
- Removed: `<flag>` (kept `<replacement behavior>`)
- References: `<0 or remaining with reason>`
- Checks: `<command>` -> `<result>`, `reused — <prior proof and why still valid>`, or `not run — <reason>`
- Files: `<changed files>`
- Follow-up: `<remote flag archive or none>`
