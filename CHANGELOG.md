# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0](https://github.com/symposium-dev/symposium/compare/symposium-v0.7.0...symposium-v0.8.0) - 2027-01-02

### Added

- *(registry)* read registries on any git host with the user's git
- *(use)* share use entries across the git worktrees of a repository
- *(sync)* name dependency plugins awaiting consent when sync cannot ask
- add telemetry hook recording facade
- stage complete telemetry recording changes
- add lock-bound telemetry maintenance
- persist telemetry maintenance scheduling
- persist telemetry recordings before publication

### Fixed

- *(eval)* check the credential with the API before any trial
- *(hooks)* count the registry refresh and hook predicates against the plugin hook budget
- *(registry)* keep git from finding the repository a linked cache directory sits in
- *(use)* honor GIT_CEILING_DIRECTORIES when finding the repository
- *(hooks)* warn when a hook file of the previous scope cannot be read
- *(use)* stop looking for the repository at a filesystem boundary, as git does
- *(use)* take a .git directory only when git can read its HEAD
- *(sync)* warn when an MCP server symposium registered cannot be removed
- *(hooks)* remove a dropped agent's hooks at both scopes and warn when removal fails
- remove user-level MCP servers after switching to project hook scope
- remove symposium hooks from the previous hook scope
- *(cli)* warn when plugin sync names no git source
- *(cli)* keep why plugin try did not check an agent under -q
- *(cli)* keep a group naming a skill file from hiding that skill's error in plugin validate
- *(cli)* keep warnings, plugin sync and plugin try results under -q and --json
- *(cli)* list a broken skill once in plugin validate when two groups reach it
- list crate skills once and report source.git groups in plugin validate
- render plugin install lines like skill install lines
- say once that a remote package manager is unavailable
- report failed fetches from plugin sync and exit non-zero
- make -q silence report progress output
- *(discovery)* resolve chained offers through the same active set sync uses
- *(discovery)* skip dependency offers a trust root already chains
- *(pm-cargo)* do not cache dependencies resolved before a Cargo.lock edit
- *(cargo)* refresh cached dependencies when a manifest changes
- *(testlib)* keep ACP session settings in the agent process
- *(predicate)* honor zero-time watches in both cache layers
- *(hooks)* keep a reload notice until the agent receives it
- *(hooks)* tell Copilot to reload skills a hook sync copies
- *(use)* let use --remove undo a consent prompt answer
- *(hooks)* tell Codex how to load skills a mid-session sync copies
- *(git)* keep distinct source identities in separate cache entries
- *(install)* preserve cached versions until their replacement succeeds

### Other

- Merge pull request #568 from willowquant/fix/eval-credential-preflight-542
- Let registry maintainers require PM prefixes during validation
- Scope depends-on predicates to a package manager
- *(registry)* say which name plugin sync takes after adding a registry
- Merge pull request #543 from fnzko/discovery-skip-chained-deps
- Merge pull request #538 from fnzko/use-across-worktrees
- Merge pull request #532 from fnzko/hook-scope-switch
- *(eval)* explain proof-bearing findings
- *(use)* say that a workspace past a filesystem boundary is outside git
- *(sync)* qualify hook scope cleanup and split the hook registration step
- *(hooks)* warn from init when the global hooks cannot be removed
- *(cli)* separate what -q keeps from where it prints
- *(eval)* describe retained skill-load evidence
- Merge pull request #549 from fnzko/cargo-cache-mtime-race
- Merge pull request #546 from fnzko/sync-consent-admission
- Merge pull request #539 from gmemuriuki/fix/530-predicate-zero-ttl
- *(discovery)* answer the consent prompt of an explicit sync in a terminal
- *(subcommands)* show an agent running a helper a used package ships
- *(subcommands)* run a helper a used package ships from a new session
- ask agents to keep llms.txt current
- fix stale statements in llms.txt and the reference
- Merge pull request #528 from gmemuriuki/test/acp-session-environment-leak
- *(predicate)* reproduce reuse after a zero-time watch
- Merge pull request #534 from fnzko/codex-midsession-skill-notice
- *(hooks)* describe pending reload notices and when Codex is told
- make empty metric snapshots loader-owned
- consolidate telemetry replacement temporaries
- prepare private telemetry state before writes
- isolate telemetry recording writes
- *(eval)* recognize native skill installs and owned bundles
- *(eval)* bind skill loads to trusted delivery identities
- *(config)* isolate log-directory environment in a subprocess
- *(install)* create the binary in the Git timeout fixture
- *(eval)* preflight and run one evaluation batch
- *(eval)* give srt a short runtime directory
- *(eval)* retain trial results safely

## [0.7.0](https://github.com/symposium-dev/symposium/compare/symposium-v0.6.0...symposium-v0.7.0) - 2026-11-18

### Added

- *(cli)* register and print symposium instead of cargo agents
- *(hook)* name each new dependency plugin only once
- *(cli)* install a symposium binary alongside cargo agents

### Fixed

- *(try)* unregister a trial's MCP servers on plugin try --remove
- *(use)* unregister the MCP servers of a plugin use --remove disables
- *(use)* install a global plugin for the user outside a workspace
- *(use)* install a crate's plugin under the crate's version
- *(use)* check and record a crate under its published name
- *(use)* keep the git cache's bookkeeping file out of installed skills
- *(plugin-tooling)* take from sync which skills plugin try checks instead of evaluating the gate again
- *(plugin-tooling)* skip the plugin try listing check where the plugin's gate does not hold
- *(plugin-tooling)* recognize a delivered plugin's skills in the Codex listing check of plugin try
- *(hooks)* continue the turn on Antigravity when a Stop hook blocks
- *(eval)* keep cargo-agents and the MCP server in the baseline check
- *(agents)* rewrite and remove hooks registered as cargo-agents hook
- *(hook)* a blocked event does not deliver its notice
- *(hook)* remember a notice only if the agent receives it
- *(hook)* remember a notice only once it is delivered
- *(agents)* skip the Codex and Goose config write when no MCP server changed

### Other

- *(use)* repeating a global install changes nothing
- Merge pull request #501 from fnzko/plugin-try-codex-listing
- Merge pull request #503 from fnzko/mcp-registration-noop-writes
- *(eval)* run one trial end to end
- deliver a global package in a workspace it does not match
- *(eval)* record attempted client launches
- *(eval)* separate trial allocation from preparation
- redirect the old reference pages
- use symposium as the primary command
- *(design)* describe the symposium hook command and eval staging
- Merge pull request #492 from fnzko/plugin-notice-once
- Merge pull request #488 from symposium-dev/symposium-binary
- *(discovery)* make the decline override auto-enable and check the hint on its own
- *(discovery)* a declined dependency plugin stays inactive
- *(hook)* drop em dashes from the consent notice
- *(eval)* distinguish runner-owned project changes
- *(eval)* grade a submission under srt
- *(eval)* write a versioned trial result
- *(eval)* decide a trial outcome
- *(release)* name the release archives after symposium
- *(eval)* record reproducible trial inputs
- *(eval)* resolve expected skill sources
- *(eval)* read Claude session metadata
- *(tests)* note that CI runs the suite with nextest
- cache only dependencies, skip debuginfo and run tests with nextest

## [0.6.0](https://github.com/symposium-dev/symposium/compare/symposium-v0.5.1...symposium-v0.6.0) - 2026-11-12

### Added

- *(status)* show revoked plugins and every dependency plugin's audit answer, and document it
- *(discovery)* say whether a candidate is audited in the prompt and hint
- *(audits)* a revoked plugin never loads
- *(audits)* audits file format, payload digest and `plugin digest`
- *(init)* preselect detected agents
- *(agents)* detect installed agents by config directory
- *(plugin-tooling)* try a local plugin in your agents
- *(plugin-tooling)* import Claude Code plugins
- *(hooks)* set CLAUDE_PLUGIN_ROOT for claude-format hooks
- *(plugin-tooling)* warn about plugins that do not port across agents
- *(agent-plugins)* register the MCP servers of a package's mcp.json
- *(agent-plugins)* accept the Agent Plugins 1.1.0 schema
- *(agent-plugins)* validate a package from its plugin.json path
- *(agent-plugins)* read Agent Plugins plugin.json packages as plugins
- *(sync)* install project plugins for Claude Code
- *(agents)* install global plugins for Antigravity CLI and Goose
- *(sync)* install plugins enabled with use --global for Codex CLI
- *(sync)* install plugins enabled with use --global for the Copilot CLI
- *(hook)* tell the agent when the session-start sync changed its plugins
- *(sync)* install plugins enabled with use --global for Claude Code
- *(config)* `[[package-manager]]` entries for ecosystems beyond cargo
- *(pm)* the cargo package manager is its own crate and its own binary
- *(pm)* a package manager's answers name its own packages, by absolute path
- *(pm)* out-of-process package managers over newline-delimited JSON-RPC
- *(hooks)* register the Stop hook for Codex
- persist aggregates in private state
- validate complete aggregate private state
- persist extension-invocation private state
- persist plugin-hook aggregate private state
- persist hook aggregate private state
- define aggregate session persistence bridge
- coordinate aggregate hook invocation staging
- model complete aggregate hook observations
- index aggregate snapshots for recovery
- persist bounded aggregate metric snapshots
- enforce daily telemetry storage limits
- append low-volume telemetry batches
- preserve telemetry day high-water state
- load and replace private telemetry state
- atomically replace telemetry files
- add exclusive telemetry storage access
- [**breaking**] rename SYMPOSIUM.toml to Symposium.toml
- cap daily public plugin hook aggregates
- add private state for hook aggregates
- record extension invocation aggregates
- *(telemetry)* define extension invocation metric rows
- *(telemetry)* admit extension invocation aggregates
- *(telemetry)* define invocation attribution inputs
- track extension invocation sessions independently
- *(telemetry)* define safe skill attribution
- *(telemetry)* update plugin hook metrics atomically
- *(telemetry)* define plugin hook metric rows
- *(telemetry)* update hook metrics atomically
- *(telemetry)* define hook metric rows
- *(telemetry)* bind low-volume rows to recording transitions
- *(telemetry)* define eligible command identities
- *(telemetry)* bind session rows to one state transition
- *(telemetry)* define extension resolution rows
- *(telemetry)* bind subjects to typed recording scopes
- *(telemetry)* define package resolution rows
- *(telemetry)* define resolution summary rows
- *(telemetry)* define agent recording rows
- *(telemetry)* model the private identity lifecycle
- *(telemetry)* implement scoped telemetry identities
- *(telemetry)* define the common recording schema

### Fixed

- *(discovery)* show an audit answer only when a list was read
- *(use)* refuse a revoked crate
- *(cli)* keep auto-update output off plugin digest's stdout
- *(audits)* make a link that leaves the crate ineligible
- *(audits)* name digest entries by the group's own path
- *(audits)* read the list from the git cache, not as a plugin registry
- *(audits)* unregister a revoked crate's MCP servers in every scope
- *(audits)* list a revoked crate's installs without running its manifest
- *(config)* resolve a relative SYMPOSIUM_HOME against the starting directory
- *(agents)* keep a user's enabled = false on the Antigravity symposium hook
- *(hooks)* run Antigravity plugin hooks and their predicates in the workspace
- *(hooks)* pass Antigravity native hook decisions and injected steps through
- *(sdk)* write a pre-tool-use deny that has no reason
- *(hooks)* read plain text from native claude and codex hooks as context
- *(hooks)* ignore portable hook output that is not a canonical output
- *(plugins)* reject a hook matcher that is not a valid regex
- *(hooks)* check hook predicates before picking a plugin's hook
- *(hooks)* skip a hook whose agent is another agent
- *(agents)* detect agents where their relocation variables point
- *(init)* preserve explicitly selected agents across detection changes
- *(plugin-tooling)* let use --remove end a trial's ownership of its entry
- *(hooks)* take a Claude hook's plain-text stdout as context
- *(plugin-tooling)* import SessionStart hooks only when they run on startup
- *(hooks)* run every matching hook of a plugin's selected format
- *(plugin-tooling)* remove only the use entry a trial added
- *(plugin-tooling)* import a command with CRLF frontmatter
- *(hooks)* keep the SessionStart refresh installer in the caller's process group
- *(hooks)* keep installers in the caller's process group outside hook dispatch
- *(hooks)* stop installer descendants and the git probe when acquisition is cancelled
- *(hooks)* kill the cargo installer when hook setup hits its deadline
- *(hooks)* kill timed-out hooks with their children and bound hook setup
- *(hooks)* name pending plugins in the mid-session notice
- *(plugins)* validate a plugin, skill or crate folder directly
- *(agent-plugins)* keep a member's skills when its plugin.json is not an Agent Plugins manifest
- *(agent-plugins)* fill a bare Symposium.toml from the plugin.json beside it
- *(agent-plugins)* start a package's stdio MCP server through /bin/sh
- *(agent-plugins)* skip a Claude Code plugin in a plugin source
- *(report)* show a repeated warning once per command
- *(agent-plugins)* label a dependency package in status
- *(agent-plugins)* install a workspace member package's skills on Windows
- *(agent-plugins)* start a package's stdio MCP server in its folder
- *(init)* leave MCP server registration to sync
- *(agent-plugins)* validate a package the same way from every path
- *(agent-plugins)* offer an MCP-only dependency package for consent
- *(agent-plugins)* keep package skill links inside the package
- *(hooks)* no dependency notice for a workspace seen the first time
- *(hooks)* bound plugin hook runtime and stop pipes from stalling dispatch
- *(hooks)* parse plugin hook stdout on any non-zero exit other than 2
- *(hook)* tell the agent how to load plugins a mid-session sync installed
- *(sync)* skip the plugin debounce when its skills changed
- *(sync)* copy the skills of a plugin an agent could not take
- *(agents)* install OpenCode skills in .opencode/skills
- *(pm)* preserve artifacts and enable plugins across ecosystems
- *(pm)* preserve remote identities and bound process lifetimes
- *(hooks)* request a Claude Code skill rescan on every SessionStart
- *(plugin)* run workspace plugin scripts on Windows
- *(plugin)* resolve a plugin's own script paths
- *(sync)* a failed package manager keeps its MCP entries too
- *(pm)* report the manifests that decide where the cargo workspace is rooted
- *(sync)* keep a skill whose refresh failed out of cleanup
- *(sync)* stage skill installs in a uniquely named directory
- *(sync)* serialize concurrent syncs with a lock
- *(sync)* stage skill installs and rename them into place
- *(sync)* install beside a dangling symlink at a skill slot
- *(sync)* keep what a plugin installed while its manifest fails to load
- *(discovery)* count a use entry only for the package it resolves to
- *(pm)* ask each package manager whether it has a name
- *(plugins)* wake a dormant plugin only by its exact registry name
- *(config)* match [plugins] entries under each package manager's rule
- *(pm)* read only crates.io sources in the cache-only crate lookup
- *(sync)* show cargo's error when cargo metadata fails
- *(crate-info)* resolve a workspace member to its own directory
- *(pm)* serve chained and enabled crates from the cargo cache outside sync
- *(agents)* keep the layout of JSON agent configs
- *(agents)* keep user hooks that share symposium's matcher group
- *(sync)* remove an MCP server the workspace no longer offers
- *(init)* clean up after removing an agent
- *(sync)* report a skill that fails to load as a warning
- *(skills)* load skills whose frontmatter has non-string values
- *(search)* list a registry entry once
- *(status)* stop listing plugin-less dependencies as active
- *(search)* match registry entries case-insensitively
- *(use)* treat widget-lib and widget_lib as one entry
- *(status)* list each declined plugin once
- *(config)* treat empty or relative directory env vars as unset
- *(config)* run without a log file when the logs dir is unwritable
- *(init)* keep and skip agent names this version does not know
- *(init)* default non-interactive init to Claude Code
- *(agents)* preserve config permissions at temp file creation
- *(agents)* keep mode and symlinks when rewriting JSON agent configs
- *(plugins)* reserve every built-in command name for plugin subcommands
- *(sync)* remove only the MCP servers symposium registered
- *(sync)* never reap skills through a symlink
- *(config)* [**breaking**] drop the [[plugin-source]] spelling of [[registry]]
- *(config)* stop writing empty agent and registry lists
- *(config)* never overwrite or auto-update from an unreadable config
- *(agents)* write a type on remote Claude Code MCP entries
- *(agents)* leave agent config files symposium cannot parse untouched
- *(agents)* honor GOOSE_PATH_ROOT for Goose MCP
- *(agents)* honor COPILOT_HOME for Copilot CLI hooks and MCP
- *(agents)* honor CODEX_HOME for Codex CLI hooks and MCP
- *(agents)* honor CLAUDE_CONFIG_DIR for Claude Code hooks and MCP
- *(telemetry)* wait for the lock release in the lock release tests
- *(sync)* keep installed skills when a registry cannot be read
- *(test)* use canonical plugin manifest names
- *(skills)* reject skill names that are not plain directory names
- *(book)* drop duplicated md/ from edit link
- *(crate-sources)* find binary-only crates missing from cargo metadata
- *(hook)* deliver plugin tool decisions to every agent
- *(telemetry)* reconcile failed invocation observations
- *(telemetry)* reconcile aggregate schemas after rebase
- *(telemetry)* derive resolution session identifiers
- *(telemetry)* carry Antigravity into identity labels
- *(telemetry)* redact private state parse errors
- *(telemetry)* record Antigravity instead of Gemini

### Other

- *(audits)* digest each payload once per invocation
- *(audits)* audits reference, `plugin digest`, and design notes
- *(hooks)* drop the other-agent format fallback that does not exist
- *(state)* drop unused record_detected_agents and order tests
- Merge pull request #388 from fnzko/hook-exit-and-timeout
- *(plugin-try)* preserve explicitly recreated enablement
- *(plugin-tooling)* cover trial ownership and CRLF imports
- *(install)* stop the gated installer on every Ctrl-C
- *(hooks)* reproduce refresh installer surviving Ctrl-C
- *(install)* cover Ctrl-C during foreground acquisition
- *(hooks)* cover installer descendants and Git probe cancellation
- *(hooks)* stop Cargo acquisition after its deadline
- *(hooks)* time hook setup without update checks or first-exec latency
- *(hooks)* cover descendant cancellation and setup deadlines
- *(agent-plugins)* cover private PATH and bare manifest validation
- *(agent-plugins)* cover discovery, activation, validation, and cwd gaps
- *(agent-plugins)* update the RFD for MCP servers in packages
- *(agent-plugins)* document MCP servers in packages
- *(agent-plugins)* document skill link containment
- *(agent-plugins)* document Agent Plugins packages
- *(hook)* find the nested workspace's skill in its project plugin
- describe partial delivery, plugin debounce and mid-session reload notices
- document project plugin delivery for Claude Code
- *(sync)* cover project plugin delivery end to end
- *(agent-plugins)* amend the RFD with what the agent probes verified
- Merge pull request #417 from emiperez95/docs/contributing-tickets
- *(hooks)* say what exit code 2 does per Codex event
- Merge pull request #421 from symposium-dev/pms-out-of-process/out-of-process
- *(pm)* require remote name normalization
- *(pm)* cover remote identity, cancellation, and hook deadlines
- *(rfd)* describe what the transcript shows
- *(eval)* decide a trial's expectations
- *(eval)* find each expected hook's event
- *(eval)* cross-check evidence with the transcript
- *(eval)* record the agent's file and shell activity
- *(eval)* read the hook runs Claude Code reports
- *(eval)* decode each message's tool calls once
- *(eval)* snapshot the hook and Symposium config
- Merge pull request #428 from gmemuriuki/feat/agent-eval-expectations
- *(eval)* inspect every skill copy without blocking
- *(eval)* read each expected hook's record
- *(eval)* record each format-on-stop run
- *(eval)* read the SessionStart hook trace
- *(eval)* read successful sync evidence
- *(eval)* decide whether sync installed each skill
- Merge pull request #427 from gmemuriuki/feat/agent-eval-claude
- *(eval)* decide skill use from each load
- *(eval)* skip a transcript line over 8 MiB
- *(eval)* edit fixtures through checked helpers
- *(eval)* replay transcripts through a stand-in claude
- *(eval)* resolve a skill read where Claude ran
- *(eval)* pair tool calls apart from skill matching
- *(eval)* read a transcript once, for its loads too
- *(eval)* check a transcript is this session's
- *(eval)* refuse Claude Code older than 2.1.316
- *(eval)* run Claude Code and read how it ended
- *(eval)* run a client session to an ending
- *(plugin)* cover workspace and Cargo-relative script paths
- *(plugin)* show a plugin's own scripts do not run
- *(sync)* retain MCP entries when a package manager fails
- *(hooks)* invalidate cached roots for new nested workspaces
- *(pm)* one `PackageManager` trait, in the SDK, whose operations fail
- *(pm)* the workspace is the project package managers report
- *(eval)* cover symlink access and failed trial setup
- *(eval)* exercise concurrent isolation and credential forwarding
- *(eval)* run trials in the client's own sandbox
- *(eval)* check trials before launch
- *(eval)* set up Symposium in a trial
- *(eval)* stage tools and link them into trials
- *(eval)* smoke-test the trial boundary under srt
- *(eval)* launch trials under srt
- *(eval)* give each trial its own environment
- *(eval)* generate each trial's srt policy
- *(eval)* lay out trials
- *(eval)* grade the repository's tasks
- *(eval)* add the store-durability task
- *(eval)* add the formatting task
- *(eval)* run each hidden check as one test
- *(eval)* run the crate's tests and fmt check
- *(eval)* build solutions with a deadline
- *(eval)* protect build scripts at custom paths
- *(eval)* check starter lockfiles with cargo metadata
- *(eval)* import solutions through editable
- *(eval)* protect the build files of a task
- *(eval)* clarify conditional compilation inside check bodies
- add a bug issue form and treat ticket type as a suggestion
- *(eval)* check tasks in CI
- *(eval)* require one test per check file
- *(eval)* parse task.toml with --check-tasks
- *(eval)* add the symposium-eval crate
- check and test every crate in the workspace
- *(sync)* retain installed skills after failed updates
- *(sync)* preserve user content at staging paths
- Merge pull request #412 from fnzko/plugin-identity-everywhere
- Merge pull request #366 from fnzko/cli-fixes
- add contributor guidance for tickets and the project board
- *(sync)* preserve MCP registrations on plugin parse failures
- *(enablement)* preserve registry precedence over dependencies
- Merge pull request #390 from fnzko/plugin-name-matching
- Merge pull request #315 from orhun/docs/add-videos
- *(enablement)* cover [plugins] name matching per package manager
- *(plugins)* key loaded plugins on their package identity
- *(pm)* preserve registry identity in cached crate lookup
- correct stale agent and skill install statements
- separate older Symposium videos with a version warning
- *(pm)* let each package manager decide which names match
- add Definition and Notes to the initiative template
- route private state fixtures through codec
- *(hook)* reproduce the SessionStart skill bug
- add an issue template for board initiatives
- stage extension-invocation aggregate state
- stage plugin-hook aggregate private state
- stage hook aggregate private state
- share bounded aggregate session tracking
- make aggregate identities reconstructible
- retain safe extension attribution in admission
- *(telemetry)* share metric snapshot decoding
- separate aggregate rows from event batches
- Merge pull request #326 from symposium-dev/telemetry/event-storage-limits
- Merge pull request #386 from fnzko/fix/config-write-mode-symlink
- *(plugins)* use find_subcommand and test against the documented names
- Merge pull request #384 from fnzko/fix/mcp-server-ownership
- *(telemetry)* centralize daily file discovery
- Merge pull request #323 from Fluzko/authoring-plugins-llms-txt
- Merge pull request #308 from orhun/docs/add-arch-btw-installation
- Update md/crate-authors/authoring-a-plugin.md
- Update md/crate-authors/authoring-a-plugin.md
- Update md/crate-authors/authoring-a-plugin.md
- Update md/crate-authors/authoring-a-plugin.md
- clarify the llms.txt subcommand example and stop listing reserved names
- reorganize llms.txt by task and have agents download it with curl
- add an llms.txt guide for agents writing plugins
- show what a subcommand's command names and that users run it too
- drop the skip-consent path and rewrite the subcommands section
- update the crate author guides for crate-shipped plugins
- explain agent evaluations through run and write walkthroughs
- Add RFD: evaluating agent tasks with and without Symposium
- *(reference)* apply review feedback on subcommands and registries
- *(reference)* bring the plugin reference in line with the code
- Merge pull request #306 from Fluzko/fix/hook-tool-decisions
- Merge pull request #324 from Fluzko/fix/skill-name-path-traversal
- Merge pull request #316 from Fluzko/symposium-toml-rename
- Merge branch 'main' into telemetry/recording-core
- Fix link to reference in install and about chapter
- *(website)* add videos page with Symposium talks and demos
- *(install)* document Arch Linux package
- bind plugin hook rows to private aggregate state
- separate plugin hook attribution from admission
- share telemetry day rollover logic
- *(telemetry)* split aggregate metric modules
- *(telemetry)* share strict row decoding
- *(telemetry)* separate schema and state modules
- *(telemetry)* prepare the recording contract for implementation

## [0.5.1](https://github.com/symposium-dev/symposium/compare/symposium-v0.5.0...symposium-v0.5.1) - 2026-10-01

### Other

- release

## [0.5.0](https://github.com/symposium-dev/symposium/compare/symposium-v0.4.0...symposium-v0.5.0) - 2026-09-30

### Added

- *(hook)* hint at new plugins when dependencies change mid-session
- [**breaking**] replace Gemini CLI with Antigravity CLI
- *(hook)* suggest `cargo agents --help` at session start
- *(help)* audience-grouped --help listing plugin-vended subcommands.
- *(plugins)* add subcommand manifest schema
- move skill layout to [package.metadata.symposium] in crate Cargo.toml

### Fixed

- *(hook)* keep every hook's context instead of the last one
- *(pm)* report registry validation failures by path, log package ones
- *(enablement)* `disable` is the last word, `use` included
- *(sync)* register hooks at the configured scope
- add `self-update` to reserved subcommand names and fix typo
- make crate_metadata module pub(crate)
- address review nits on source.crate

### Other

- Merge pull request #301 from symposium-dev/pm-sdk-offers
- *(plugins)* `Plugin` is the validated plugin, `PluginManifest` its content
- *(pm)* package managers return unvalidated plugins
- *(sdk)* the manifest schema and predicate syntax belong to the SDK
- clear the standing clippy warnings
- *(crate-authors)* the hook handler guide names a crate that exists
- document Antigravity CLI and drop Gemini CLI
- Fix CI issues
- Format
- *(rfd)* address agent-plugins review feedback
- *(rfd)* record agent-plugins findings from probing real agents
- *(rfd)* add implementation details to agent-plugins RFD
- *(rfd)* clarify agent-plugins RFD
- *(rfd)* propose Agent Plugins interoperability
- Merge pull request #212 from swjng/feat/parse-copilot-tool-args
- Merge pull request #274 from Fluzko/mcp-registration-paths
- Merge pull request #267 from gmemuriuki/feat/windows-ci
- RFD updates
- *(rfd)* describe the PM interface and cargo PM as they are meant to work
- Add user-managed plugins sub-RFD
- Add PM interface, cargo PM, and discovery & sync sub-RFDs
- Add plugin model sub-RFD
- *(reference)* document use/search/status, enablement, and PM sources
- *(design)* update module-structure, flows, and the RFD for the PM layer
- Add the enablement commands: use, search, status
- Introduce the package-manager layer and reshape plugin/skill resolution
- Merge branch 'main' into symposium-mcp-design
- Merge pull request #262 from kurasaiteja/rfd-predicate-caching
- predicate caching RFD v4
- predicate caching RFD v3
- predicate caching RFD v2
- predicate caching
- Merge pull request #253 from nikomatsakis/register-centric-plugins-rfd
- Merge pull request #254 from nikomatsakis/config-normalization
- Merge pull request #247 from abusch/push-yzlulwltuttq
- Add link in summary
- Minor updates to the blog post
- Add draft of next blog post
- Add basic telemetry infra. Add Stop hook event.
- Add RFD process with tooling and CI enforcement
- Make WorkspaceCrate and LoadedWorkspace non-exhaustive
- Address PR review feedback
- Use symposium-sdk types directly instead of re-exporting
- Require SymposiumDirs when constructing WorkspaceDeps
- Add SymposiumDirs to symposium-sdk for shared path resolution
- Add WorkspaceDeps with in-process and disk caching
- Introduce symposium-sdk crate and refactor main crate to use it
- Make sync debounce configurable; add change-detection test
- change debounce to 5sec
- Update tests and docs for sync_skill_dir changes
- Unify skill installation into sync_skill_dir
- Document that custom predicates are globally available across plugins
- Introduce CustomPredicateRegistry newtype
- Add integration tests for argument passing and witness-driven crate source
- Document and test that empty/whitespace args are not passed
- Fail predicate on any malformed witness entry
- Fail predicate when stdout is non-empty but not valid witness JSON
- Add integration tests for argument passing and witness-driven crate source
- Fix CI: replace /bin/true with script-based test helpers
- Add tests for field syntax boundary enforcement
- Reject function-call syntax in the `crates` field
- Consolidate predicate name validation and fix CrateList comma parsing
- Integrate custom predicate evaluator into PredicateContext
- Add custom predicate extensions via [[predicate]]
- Validate skills with negated crate
- Add crate predicate and lower crates field to it
- Change from shell predicates to more general predicates
- Add shell_predicates field
- Merge pull request #234 from nikomatsakis/cargo-agents-sync-verbose
- Add a sentence about global use case
- Add global install option for cargo and add env vars
- pacify the merciless fmt
- add Plugin::get_installation, capture subcommand output, snapshot tests
- pacify the merciless cargo fmt
- *(help)* hoist section headings into shared constants
- Agent help guidance:
- add the built-in dispatch step to hook-flow.md, an "Agent
- document the --help renderer and reclassify crate-info
- dispatch external `cargo agents <name>` via clap catch-all
- *(plugins)* pass empty source_name to scan_source_dir
- *(installation)* lift hook resolver into shared module
- Merge pull request #236 from nikomatsakis/skills-from-specific-crate
- make init and sync modules pub(crate)
- redesign source.crate as a nested table
- apply fmt
- improve docs
- Add `source.crate` field to decouple skill fetch target from activation predicates
- pacify the merciless fmt
- fix macOS CI test failure (symlink canonicalization)
- Also watch battery-pack.toml for sync staleness
- pacify the merciless fmt
- Skip auto-sync when Cargo.lock is unchanged
- pacify the merciless fmt
- Add user-facing hook documentation and SDK guide
- Add design tenets and hook architecture docs
- Implement per-plugin hook format selection
- Introduce symposium-hook SDK crate
- Change default crate skills path from `.symposium/skills` to `skills`

## [0.4.0](https://github.com/symposium-dev/symposium/compare/symposium-v0.3.0...symposium-v0.4.0) - 2026-05-14

### Added

- inject update nudge into session-start hook additionalContext
- add self-update command and auto-update infrastructure

### Fixed

- normalize CURRENT_VERSION in test snapshots for release compatibility
- use atomic rename in mock cargo install to avoid "Text file busy"
- rustfmt formatting and switch version check to cargo search

### Other

- remove binary download, default auto-update to on, add init prompt
- auto-update re-exec for both sync and hook invocations
- end-to-end auto-update re-exec with mock cargo install
- snapshot output for update check tests with expect_test
- capture Output messages, assert update warning text
- move auto-update check into cli::run, add integration tests
- move cargo override from env var to Symposium field
- cargo search, cargo_command() helper, tests, hook update behavior
- SkillOrigin keyed on source location, readable Crate dirs
- demotion to suffixed names when a new origin introduces a conflict
- promotion to unsuffixed slot when origin conflict disappears
- only suffix skill dirs with origin hash on conflict
- dispatch on group source via single match in load_skills_for_group
- SkillOrigin::Git keys on (repo, commit_sha, skill_path)
- per-group disambiguator on SkillOrigin::Plugin; sha2 hash
- introduce SkillOrigin and dedup skill installs by origin
- add has_symposium_marker helper
- address review comments
- drop unimplemented 'distribution: workspace' section
- rewrite workspace-skills page
- Document workspace skills in user guide
- Add agents-syncing: mirror user-authored skills across agent dirs

## [0.3.0](https://github.com/symposium-dev/symposium/compare/symposium-v0.2.1...symposium-v0.3.0) - 2026-05-13

### Added

- track installed skills via per-skill `.symposium` marker file
- resolve crate-sourced skills during sync
- add matched_crates predicate resolution
- add crate_path skill source type with parse-time validation

### Fixed

- resolve path dependencies in crate-info command
- *(doc)* Add GitHub and Zulip links.

### Other

- Merge pull request #216 from nikomatsakis/gitignore-strategy
- pacify the merciless cargo-fmt
- rename publishing-skills.md to authoring-a-plugin.md; add mdbook redirects
- extract normalize_crate_name helper for hyphen/underscore equality
- introduce CratePathSource newtype for the CratePath payload
- make PluginSource an enum preserving shorthand vs explicit crate_path
- rewrite crate-author documentation for crate-sourced skills
- remove agent-specific directories
- update stale `crate` subcommand to `crate-info`
- Merge pull request #203 from jlizen/clippy/collapsible-if-and-plugins-misc
- Merge pull request #205 from jlizen/clippy/trivial-mechanical
- Merge pull request #202 from jlizen/main
- Refactor installation schema, again
- Refactor hook installation schema
- Add ability to resolve hooks using distributions.
- Merge pull request #192 from anaslimem/claude-updated-input-json

## [0.2.1](https://github.com/symposium-dev/symposium/compare/symposium-v0.2.0...symposium-v0.2.1) - 2026-04-21

### Other

- Add authorship, fix typo, and link to foundation blog
- Fix RTK link
- Merge pull request #186 from symposium-dev/initial-blog
- Apply suggestions from code review
- suggested copy edits
- Update homepage
- Add blog with initial post

## [0.2.0](https://github.com/symposium-dev/symposium/compare/symposium-v0.1.0...symposium-v0.2.0) - 2026-04-21

### Added

- add Gemini BeforeAgent hook and cross-agent event mapping
- filter to direct dependencies only
- crate predicate system with wildcard, plugin-level filtering, and MCP server filtering
- directory-based plugins with SYMPOSIUM.toml and plugin source discovery
- dual-mode agent integration test infrastructure
- add hook-scope config (global vs project)
- wire plugin MCP servers through sync_agent
- add MCP server registration and unregistration for all agents
- add McpServerEntry type and mcp_servers field to plugin manifest
- add plugin format routing via HookFormat
- add support for Codex CLI, Kiro, OpenCode, and Goose agents
- add --remove-agent flag to init and sync
- support multiple agents via [[agent]] config entries
- support project-level plugin sources and self-contained mode
- add SessionStart hook with plugin session-start-context
- reframe install, about page
- implement cargo-agents CLI with init, sync, and hook flows

### Fixed

- fixup! WIP--merge into 1: refactor: restructure documentation navigation and consolidate pages
- fixup! docs: expand install guide and agent MCP server documentation
- fixup! fix: auto-sync cwd resolution falls back to process cwd
- fixup! feat: crate predicate system with wildcard, plugin-level filtering, and MCP server filtering
- fixup! feat: directory-based plugins with SYMPOSIUM.toml and plugin source discovery
- fixup! feat: directory-based plugins with SYMPOSIUM.toml and plugin source discovery
- fixup! feat: directory-based plugins with SYMPOSIUM.toml and plugin source discovery
- fixup! feat: crate predicate system with wildcard, plugin-level filtering, and MCP server filtering
- fixup! feat: crate predicate system with wildcard, plugin-level filtering, and MCP server filtering
- fixup! feat: crate predicate system with wildcard, plugin-level filtering, and MCP server filtering
- auto-sync cwd resolution falls back to process cwd
- use XDG_STATE_HOME for logs directory
- Kiro agent config needs tools and resources fields
- handle events without agent-specific handlers gracefully
- make --add-agent additive and fix project agent resolution
- pre-select existing agents in prompt and remove hooks on unconfig
- split Copilot hook registration for global vs project paths
- use Symposium.home_dir for global hook registration instead of dirs::home_dir

### Other

- update the name of the book
- fmt
- Support cargo subcommand convention for 'cargo agents'
- fmt
- Keep 'symposium' as the agent/server identity name
- Rename binary from symposium to cargo-agents
- hide agent-facing CLI commands and rename `crate` to `crate-info`
- fixup warning
- cargo fmt
- WIP--merge into 1: refactor: restructure documentation navigation and consolidate pages
- WIP--merge into 6: feat: crate predicate system with wildcard, plugin-level filtering, and MCP server filtering
- WIP--merge into 5: feat: directory-based plugins with SYMPOSIUM.toml and plugin source discovery
- WIP--merge into 1: refactor: restructure documentation navigation and consolidate pages
- remove session_start_context from plugins
- remove activation field from skills
- expand install guide and agent MCP server documentation
- restructure documentation navigation and consolidate pages
- pacify the merciless cargo fmt
- simplify configuration: remove per-project config
- Simplify CLI: remove start command, crate --list, and skills output
- Remove built-in MCP server
- Remove start command from MCP server, inline dispatch into CLI
- Merge pull request #175 from nikomatsakis/azure-range
- pacify the merciless cargo fmt
- Add test for non-object container recovery in JSON MCP registration
- Fix Goose stale-entry updates and add YAML quoting tests
- Clarify Copilot MCP registration format in design doc
- Strengthen Codex stale-entry update test
- Replace deprecated serde_yaml with serde_yaml_ng
- Document Goose stale-entry limitation
- Quote command and args in Goose YAML snippet
- Include env/headers in server_to_json when non-empty
- Harden register_json_mcp_servers against non-object container
- Panic on unknown McpServer variants instead of silent fallback
- Remove builtin MCP server variant
- Add MCP server documentation and use type = "builtin" for builtin entries
- add MCP server registration docs to all agent detail files
- move symposium binary resolution to Symposium struct
- convert agents module to directory structure
- Remove skill nudging and activation tracking
- pacify the merciless fmt
- minor fixes — Output::is_quiet, non-interactive init, docs
- update test harness and integration tests for new hook API
- replace generic hook dispatch with agent-owned wire formats and plugin format routing
- introduce canonical symposium hook types
- Fmt and add CI check
- rename agent detail docs, add disclaimers and primary source links
- rename reference/ to agent-details/ and add cross-agent comparison
- document session-start-context in plugin definition reference
- verify hook removal when switching agents
- revert CLI naming from cargo-agents back to symposium
- verify self-contained excludes user skills from sync
- use fixtures for project plugin source tests
- add integration tests for project plugin sources and self-contained mode
- add command flow docs, agent details, and misc reference updates
- the heck
- rewrite getting-started guide for cargo-agents
- Review comments
- Allow calling hooks with other agents. Fix claude output.
- Add copilot
- Add Gemini BeforeTool hook
- Typo in PR template
- Add adapter skeleton for hooks
- Review nits. Add merge docs and cfg out tests using sh
- Forward hooks output
