---
"@rustrak/server": minor
"docs": patch
---

Session replay recordings are scrubbed as they are stored, as Relay does: card numbers, private keys, passwords in URLs, bearer tokens, social security numbers, values under keys named like a secret, and IP addresses when the project stores none become `[Filtered]`, in the recording and in the replay's visited URLs. On by default; **Settings → Data → Scrub session replays** (`scrub_replays`) turns it off per project.
