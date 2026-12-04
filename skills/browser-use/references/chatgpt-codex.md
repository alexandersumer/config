# ChatGPT and Codex

Use the host's browser extension for signed-in Chrome. Discover its tools and live browsers before asking the user to select a tab. Use the documented selector for a browser or tab mention when provided.

## When Chrome omits the profile name

Identify the configured profile by a unique live label or a tab or window the user confirmed. If the live profile is unlabeled, use the unique extension instance ID saved for that profile in `~/.config/browser-use/chrome-profiles.json`. Use current browser and tab IDs from the tool. A conflicting live label disqualifies the candidate.

If none matches, ask once for a tab mention or confirmation of a specific window or tab. A lone unlabeled extension establishes connectivity only. A reinstall can change the instance ID. When a live label or the user's confirmation identifies a new ID, save it for later chats. Write it atomically, preserve other mappings, and keep instance IDs unique. If saving fails, continue in the verified profile and report the save failure.

## When a browser step fails

- For a stale or busy tab, keep the browser binding and find or open a task tab in the same profile. After a timeout, check whether the tab opened or navigation landed before retrying. An empty tab list does not mean Chrome disconnected.
- If Chrome disconnects, rediscover it once and verify the profile against live state. If it is still absent, follow the tool's connection recovery.
- If Chrome reaches its session-rule limit, reuse an idle tab owned by this task or use a supported provider API or CLI. Retry tab creation when capacity changes.
- Honor a pending takeover reported by the tool. An earlier sign-in handoff or a tab left open is not evidence that the user must act again. Check live state before asking.
