# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.4](https://github.com/symposium-dev/symposium/compare/symposium-install-v0.1.3...symposium-install-v0.1.4) - 2026-12-22

### Added

- *(registry)* read registries on any git host with the user's git

### Fixed

- *(registry)* keep git from finding the repository a linked cache directory sits in
- *(git)* keep distinct source identities in separate cache entries
- *(install)* preserve cached versions until their replacement succeeds

### Other

- *(git)* reproduce distinct subpaths sharing cached content
- *(install)* reproduce failed replacement deleting the cached version

## [0.1.3](https://github.com/symposium-dev/symposium/compare/symposium-install-v0.1.2...symposium-install-v0.1.3) - 2026-11-18

### Added

- *(cli)* register and print symposium instead of cargo agents

### Fixed

- *(use)* keep the git cache's bookkeeping file out of installed skills

## [0.1.2](https://github.com/symposium-dev/symposium/compare/symposium-install-v0.1.1...symposium-install-v0.1.2) - 2026-11-12

### Added

- *(pm)* out-of-process package managers over newline-delimited JSON-RPC

### Fixed

- *(audits)* read the list from the git cache, not as a plugin registry
- *(hooks)* keep installers in the caller's process group outside hook dispatch
- *(hooks)* stop installer descendants and the git probe when acquisition is cancelled
- *(hooks)* kill the cargo installer when hook setup hits its deadline
- *(install)* create git cache dir before copying fetched source

## [0.1.1](https://github.com/symposium-dev/symposium/compare/symposium-install-v0.1.0...symposium-install-v0.1.1) - 2026-10-01

### Other

- release

## [0.1.0](https://github.com/symposium-dev/symposium/releases/tag/symposium-install-v0.1.0) - 2026-09-30

### Other

- Add auto-update logic for installations
- Add custom predicate extensions via [[predicate]]
- Add global install option for cargo and add env vars
- introduce GitSource enum and reduce git API surface
- extract symposium-install crate and make symposium-hook async
