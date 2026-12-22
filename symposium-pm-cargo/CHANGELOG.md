# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.2](https://github.com/symposium-dev/symposium/compare/symposium-pm-cargo-v0.1.1...symposium-pm-cargo-v0.1.2) - 2026-12-22

### Fixed

- *(pm-cargo)* do not cache dependencies resolved before a Cargo.lock edit
- *(cargo)* refresh cached dependencies when a manifest changes

## [0.1.1](https://github.com/symposium-dev/symposium/compare/symposium-pm-cargo-v0.1.0...symposium-pm-cargo-v0.1.1) - 2026-11-18

### Added

- *(cli)* register and print symposium instead of cargo agents

## [0.1.0](https://github.com/symposium-dev/symposium/releases/tag/symposium-pm-cargo-v0.1.0) - 2026-11-12

### Added

- *(agent-plugins)* read Agent Plugins plugin.json packages as plugins
- *(pm)* the cargo package manager is its own crate and its own binary

### Fixed

- *(plugins)* validate a plugin, skill or crate folder directly
- *(agent-plugins)* offer an MCP-only dependency package for consent
