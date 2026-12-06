---
name: Sky beta bug
about: Report an installation, MCP or task failure
---

## Environment

- Sky version (`sky-rs --version`), or release tag and archive name if installation failed
- OS and architecture
- MCP client and version, if the failure involved an agent
- Check engine, if used (macOS native sandbox, Docker, Podman or host)
- Provider mode (ChatGPT or API) and configured worker model, if relevant

## Reproduction

Give the command or MCP tool name, a small shareable example, what you expected and what actually happened. Include the exact error, exit code or terminal `state`. For a task failure, mention whether a candidate was returned and which check failed. For an installation failure, say which step last succeeded.

This issue is public. Review snippets from `doctor`, the receipt or the log before posting. Remove credentials, private paths, prompts and project contents.
