<!--
    STYLE GUIDELINES:

    - Avoid promotional language: no "rich", "powerful", "easy", etc.
    - No "Benefits" sections - they're promotional by nature
    - No duplicate table of contents at chapter ends
    - Be factual and technical, not persuasive
    - Describe what the system does, not why it's good
-->

# Summary

- [Introduction](./introduction.md)
- [About symposium](./about.md)
- [Videos](./videos.md)
- [Blog](./blog/outline.md)
  - [Announcing Symposium (2026-04-21)](./blog/announcing-symposium.md)
  - [A Maturing Symposium (2026-07-03)](./blog/a-maturing-symposium.md)

# User's guide

- [Installing Symposium](./install.md)
- [Workspace skills](./workspace-skills.md)
- [Custom plugin sources](./custom-plugin-source.md)

# For crate authors

- [Supporting your crate](./crate-authors/supporting-your-crate.md)
- [Authoring a plugin](./crate-authors/authoring-a-plugin.md)
- [Writing a hook handler](./crate-authors/writing-a-hook-handler.md)

# Appendices

- [Reference](./reference/README.md)
  - [The `symposium` command](./reference/symposium.md)
    - [`symposium init`](./reference/symposium-init.md)
    - [`symposium sync`](./reference/symposium-sync.md)
    - [`symposium search`](./reference/symposium-search.md)
    - [`symposium use`](./reference/symposium-use.md)
    - [`symposium status`](./reference/symposium-status.md)
    - [`symposium self-update`](./reference/symposium-self-update.md)
    - [`symposium plugin`](./reference/symposium-plugin.md)
    - [`symposium crate-info`](./reference/symposium-crate-info.md)
    - [`symposium telemetry`](./reference/symposium-telemetry.md)
    - [Unstable agent commands](./reference/symposium-unstable.md)
      - [`symposium hook`](./reference/symposium-hook.md)
  - [Supported agents](./reference/supported-agents.md)
    - [Antigravity CLI](./reference/agents/antigravity.md)
    - [Claude Code](./reference/agents/claude.md)
    - [GitHub Copilot](./reference/agents/copilot.md)
    - [Codex CLI](./reference/agents/codex.md)
    - [Kiro](./reference/agents/kiro.md)
    - [OpenCode](./reference/agents/opencode.md)
    - [Goose](./reference/agents/goose.md)
  - [Configuration](./reference/configuration.md)
  - [Plugin sources](./reference/plugin-source.md)
  - [Audits file](./reference/audits.md)
  - [Plugin definition](./reference/plugin-definition.md)
  - [Agent Plugins packages](./reference/agent-plugins.md)
  - [Symposium hook events](./reference/hook-events.md)
  - [Skill definition](./reference/skill-definition.md)
  - [Dependency predicates (`depends-on`)](./reference/depends-on.md)
  - [Predicates](./reference/predicates.md)
- [Contribution guide](./anchorbook/contributing.md)
