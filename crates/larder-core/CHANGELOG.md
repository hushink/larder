# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.0](https://github.com/hushink/larder/compare/larder-core-v0.6.0...larder-core-v0.7.0) - 2026-12-05

### Other

- *(deps)* [**breaking**] update shaul to 4.1.0

## [0.6.0](https://github.com/hushink/larder/compare/larder-core-v0.5.2...larder-core-v0.6.0) - 2026-12-03

### Other

- *(deps)* update shaul to 3.0.1

## [0.5.2](https://github.com/hushink/larder/compare/larder-core-v0.5.1...larder-core-v0.5.2) - 2026-12-03

### Added

- *(sources)* add built-in GitHub release source

## [0.5.1](https://github.com/hushink/larder/compare/larder-core-v0.5.0...larder-core-v0.5.1) - 2026-12-03

### Added

- *(core)* add pluggable artifact source resolution

## [0.5.0](https://github.com/hushink/larder/compare/larder-core-v0.4.0...larder-core-v0.5.0) - 2026-12-03

### Added

- *(core)* add optional verified download cache

### Other

- *(core)* make InstallerSpec non-exhaustive

## [0.4.0](https://github.com/hushink/larder/compare/larder-core-v0.3.2...larder-core-v0.4.0) - 2026-12-03

### Added

- *(installers)* add optional 7z archive installer

## [0.3.2](https://github.com/hushink/larder/compare/larder-core-v0.3.1...larder-core-v0.3.2) - 2026-12-03

### Added

- add batch upgrades and harden elevated handoffs

### Other

- Merge branch 'main' into feat/upgrade-many

## [0.3.1](https://github.com/hushink/larder/compare/larder-core-v0.3.0...larder-core-v0.3.1) - 2026-12-02

### Added

- add elevated upgrade suspend and resume API

## [0.3.0](https://github.com/hushink/larder/compare/larder-core-v0.2.0...larder-core-v0.3.0) - 2026-12-02

### Other

- make extensible public structs non-exhaustive

## [0.2.0](https://github.com/hushink/larder/compare/larder-core-v0.1.1...larder-core-v0.2.0) - 2026-12-02

### Added

- *(core)* add an optional tracing feature
- *(core)* stage archive installs before moving them into place
- *(core)* add opt-in auto rollback for failed installs
- *(core)* add stable localization codes to events and approvals
- *(core)* emit the documented install and uninstall phases
- *(core)* add install_many_with_elevation
- *(core)* add job handles with per-job cancellation
- *(core)* add a LocalFetcher for file URLs
- *(core)* harden job contracts and scheduler

### Fixed

- *(core)* clear the staging root during auto rollback

### Other

- expect the cleanup phase in the install sequence
- refresh NOTICE files for the tracing dependency
- *(core)* keep the TOML error type out of the public API
- *(core)* split engine helpers into modules

## [0.1.0](https://github.com/hushink/larder/releases/tag/larder-core-v0.1.0) - 2026-11-29

### Added

- initial larder workspace

### Other

- bump minisign-verify to 0.3
- bump sha2 to 0.11 and hmac to 0.13
- normalize license notices to LF and drop temporary CI job
