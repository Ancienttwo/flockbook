<!-- Each user-visible change adds one line here, in the same branch. At release this file becomes vX.Y.Z.md. -->
## What's New in vX.Y.Z

One short line: what this release is about.

### ✨ New

- Herdr mod: the Chat and Resources screens can go into a layout of your own as single blocks (`{"mod": "flockbook", "props": {"view": "chat"}}` or `"resources"`); each has a card folder for the Herdr gallery. They follow the tab you show; Resources says when the helper is missing.
- Herdr mod: a reports inbox (Settings, off by default). Reports that worker agents leave with `flockbook-modfeed inbox post` go into the target agent's box as one block when it is idle and you are not typing to it, and the chat shows them as one "↳ N reports" line. A bar over the box says how many wait for the shown agent; a click lists them.

### 🔒 Security

### 🐛 Bug Fixes

### ⚙️ Changes
- Summaries: the settings now show what the Claude Code runs cost (at API prices), and the helper keeps their tokens.
