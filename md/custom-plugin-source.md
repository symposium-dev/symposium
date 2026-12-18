# Custom plugin sources

Custom plugin sources let you define your own sets of plugins without putting them in the [central recommendations repository][rr].

[rr]: https://github.com/symposium-dev/recommendations

Custom plugin sources are useful for:

- **Company-specific plugins** — internal tools and guidelines for your organization
- **Development plugins** — local plugins you're working on

## Custom plugins in your home directory

[plugin definitions](./reference/plugin-definition.md) or [standalone skills](./reference/skill-definition.md) added to the `~/.symposium/plugins` directory will be registered by default and propagated appropriately to your other projects.

## Adding your own custom sources

You can also define a custom plugin source in a git repository or at another path on your system. Each one is a `[[registry]]` entry.

### Git repository

Add a remote Git repository as a registry:

```toml
# In ~/.symposium/config.toml
[[registry]]
name = "my-company"
git = "https://github.com/mycompany/symposium-plugins"
auto-update = true
```

The repository can be on GitHub, GitLab, or any other host your `git` can reach, over HTTPS or SSH:

```toml
[[registry]]
name = "my-company"
git = "git@gitlab.mycompany.com:platform/symposium-plugins.git"
```

To read a branch other than the default one, or a tag, add `branch = "stable"` or `tag = "v1.0"` to the entry.

Run `symposium plugin sync my-company` once after adding it. [Git registries](./reference/configuration.md#git-registries) explains how Symposium authenticates and when it refreshes the registry.

We recommend creating a CI tool that runs [`symposium plugin validate`](./reference/symposium-plugin.md) on your repository with every PR to ensure it is properly formatted.

### Local directory

Add a local directory as a registry:

```toml
[[registry]]
name = "local-dev"
path = "./my-plugins"
auto-update = false
```

## Structure of a plugin source

See the [reference section](./reference/plugin-source.md) for details on what a plugin source looks like.

## Managing sources

The [`symposium plugin`](./reference/symposium-plugin.md) command allows you to perform operations on the installed plugin sources, like synchronizing their contents or validating their structure.
