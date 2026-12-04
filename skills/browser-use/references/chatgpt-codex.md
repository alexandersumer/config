# ChatGPT and Codex

Discover the browser controls exposed to this chat, including deferred tools. Work mode alone does not establish local browser access. Follow the tool's first-call instructions. Use the documented entry point for an explicit browser or tab mention. Otherwise, start with live inventory when the requested profile needs identification.

## Identify the requested profile

Use a unique live profile label or a browser or tab the user identified as that profile. A confirmation in chat counts if the named window or tab identifies one live extension. Otherwise, check `~/.config/browser-use/chrome-profiles.json` before asking. Match the requested profile's saved extension instance ID against the live inventory, including unlabeled entries. Require a unique match. A conflicting live label rules out the candidate. Bind the verified extension using the documented selector and current IDs, then continue.

If Chrome is connected and the profile is still ambiguous, explain what is unverified and ask once for a tab mention or confirmation of a specific visible window or tab. A lone unlabeled extension establishes connectivity only. A reinstall can leave the saved ID stale.

When a live label or the user's identification verifies a new instance ID, save it under the profile name in that local JSON file for later chats. Update it atomically, preserve other profiles, and refuse to assign the same ID to two profiles. If saving is unavailable, continue with the verified instance in this chat and report that the mapping could not be saved.

## Open and complete the task

Use the host's session naming option before opening or claiming tabs. Give new work a short, emoji-prefixed name so Chrome groups it by task. Reuse your existing task tab when it holds the relevant state. Open a fresh tab in the verified profile when another task uses the existing tab or when no tab is needed from the user. Use a specifically requested tab when the task depends on its open state.

Check the signed-in account separately. Use the live page to perform and verify the requested action. When a provider's automation skips an authorized step, open its UI and inspect the step before deciding whether user input is needed. After a submission, check the saved state or resulting status before retrying. Follow the tool's tab cleanup rules.

## Recover at the point of failure

- **Stale, missing, or busy tab.** Keep the verified browser binding. Find your current task tab or open the target in a fresh tab in that profile. An empty tab list is normal after cleanup. Ask for help with a busy tab only if the task needs state unique to that tab.
- **Tab creation or navigation timeout.** Check live inventory for the attempted tab before retrying. Reuse it if it opened. Follow the tool's troubleshooting guidance and use a bounded longer timeout if supported and justified by observed latency.
- **Missing extension or disconnect.** Refresh discovery once, following first-call instructions if the tool reset. If Chrome returns, identify the profile using the steps above and use fresh tab state. If the extension stays absent, report the missing extension and use the host's documented connection recovery.
- **Chrome session-rule limit.** If a new tab fails, use an idle tab you already control for this task and navigate it to the target. Preserve tabs with unsaved work and user-owned tabs. Use an authenticated provider API or CLI if it supports the action. Retry tab creation only after evidence that capacity has changed.

## Manual action

Use the host's takeover flow only when the current tab actually requires a manual step. Identify the exact step and how to resume. Honor a takeover the tool reports as pending. On a later task or continuation, use fresh browser state. An earlier sign-in handoff, a kept-open tab, or a new chat message is not evidence that Chrome control needs to be returned.

A missing business decision or action approval is a separate question. Ask for the specific decision or approval when it is required.
