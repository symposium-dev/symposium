# Plugin sources

A **plugin source**, configured as a [`[[registry]]`](./configuration.md#registry) entry and called a *registry* in the rest of these docs, is a local directory or a git repository containing plugins and standalone skills that Symposium discovers automatically. Symposium searches it recursively to find all available extensions.

## Discovery rules

Symposium scans a registry recursively to find plugins and standalone skills:

* A [plugin](./plugin-definition.md) is a directory that contains a `Symposium.toml` file. A registry plugin gets no default `skills/` group: its skills load only through the `[[skills]]` groups its manifest declares (for example `source.path = "skills"`).
* An [Agent Plugins package](./agent-plugins.md) is a directory that contains a `plugin.json` and no `Symposium.toml`.
* A directory that contains a `SKILL.md` and neither of those manifests is loaded as a plugin with default values: named for the skill's frontmatter `name` (required, as for every registry skill), with the skill's frontmatter `depends-on` and `predicates` acting as the plugin's activation gate. A skill without an [activation gate](./plugin-definition.md#top-level-fields) loads *dormant* (it activates once you enable it by name with [`symposium use`](./symposium-use.md)), exactly like a gateless `Symposium.toml` plugin.

**We do not allow these entries to be nested within one another.** When we find a directory that is a plugin, a package or a skill, we do not search its contents any further. The registry root itself must not be an entry: a configured registry whose root contains a `Symposium.toml`, a `plugin.json` or a `SKILL.md` is reported and loads nothing. Put each plugin or skill in a subdirectory instead.

A Claude Code plugin (a directory with a `.claude-plugin/plugin.json` and no `Symposium.toml` or `plugin.json` of its own) is not read: it is skipped with a warning, and none of its skills load. Since nothing in it could load, the registry's other plugins are still removed when they go away. A registry root that is a Claude Code plugin is an error.

A directory that Symposium installed itself, marked by a `.symposium` file inside it, is skipped: installed copies are never read back as sources.

### Example structure

```text
plugin-source/
  my-plugin/
    Symposium.toml        # plugin
    skills/               # not a separate entry (loaded through my-plugin's [[skills]] groups)
      basic/
        SKILL.md
  serde-skill/
    SKILL.md              # standalone skill
  nested/
    deep/
      tokio-skill/
        SKILL.md          # standalone skill (found recursively)
  mixed/
    Symposium.toml        # plugin
    SKILL.md              # ignored (the plugin takes precedence)
  pdf-tools/
    plugin.json           # Agent Plugins package
```

## Configuration

Registries are configured in your `config.toml` file. See the [Configuration reference](./configuration.md) for details on setting up local directories, git repositories, and built-in sources.

## Validation

You can validate a registry directory:

```bash
# Validate all plugins and skills in a directory, checking that crate names exist on crates.io
symposium plugin validate path/to/plugin-source/

# Same, but skip the crates.io check
symposium plugin validate path/to/plugin-source/ --no-check-crates
```

This scans the directory, attempts to load all plugins and skills, and reports any errors found. A directory that is itself a plugin or a skill is validated as that one entry.
