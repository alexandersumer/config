# ChatGPT and Codex

Discover the browser controls exposed to this chat, including deferred tools. Work mode alone does not establish local browser access. Follow the tool's first-call instructions. Use the documented entry point for an explicit browser or tab mention. Otherwise, start with live inventory when the requested profile needs identification.

## Identify the requested profile

Match a live Chrome extension using the tool's profile label or a user selection that identifies the profile. If the label is absent, match its extension instance ID against a verified binding from this host. If this chat has no verified binding and can read local files, read `~/.config/browser-use/chrome-profiles.json` before asking. The optional file maps profile names to verified extension instance IDs. Require a unique match. An explicit conflicting label rules out the saved binding. A lone unlabeled extension proves connectivity only.

Bind the verified extension using the documented selector and current inventory. Use the current browser and tab IDs. A user mention is unnecessary when the profile can already be identified. Check the signed-in site account separately after binding.

## Recover at the point of failure

- **Missing extension or disconnect.** Refresh discovery once. If the verified extension returns under a new browser ID, use that ID and continue. After a tool reset, follow its first-call instructions again.
- **Missing, stale, or busy tab.** Keep the verified browser binding. Find another matching tab or open the target URL in a fresh tab in that same browser. An empty tab list does not disconnect the browser. If the task specifically needs state from a busy tab, respect its other session's control and ask for help only if that state cannot be reached from a fresh tab.
- **Navigation timeout.** Check whether the attempt opened a tab or reached the page before retrying. Follow the tool's troubleshooting guidance and use a bounded longer timeout if supported and justified by observed latency.
- **Chrome session-rule limit.** Use an authenticated provider API or CLI when it supports the requested operation. For browser-only work, retry after Chrome restarts or there is evidence the rule capacity has changed.

Follow the host's supported flow for site access or sign-in. If the profile is still ambiguous, ask for a host browser or tab selection that identifies it. If the required controls are absent after discovery, use the host's supported setup or desktop handoff. Name the specific blocker and preserve the requested profile.
