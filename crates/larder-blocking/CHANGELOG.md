# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.0](https://github.com/hushink/larder/compare/larder-blocking-v0.6.0...larder-blocking-v0.7.0) - 2026-12-05

### Other

- *(deps)* [**breaking**] update shaul to 4.1.0

## [0.6.0](https://github.com/hushink/larder/compare/larder-blocking-v0.5.2...larder-blocking-v0.6.0) - 2026-12-03

### Other

- *(deps)* update shaul to 3.0.1

## [0.5.1](https://github.com/hushink/larder/compare/larder-blocking-v0.5.0...larder-blocking-v0.5.1) - 2026-12-03

### Added

- *(core)* add pluggable artifact source resolution

## [0.5.0](https://github.com/hushink/larder/compare/larder-blocking-v0.4.0...larder-blocking-v0.5.0) - 2026-12-03

### Added

- *(core)* add optional verified download cache

## [0.4.0](https://github.com/hushink/larder/compare/larder-blocking-v0.3.2...larder-blocking-v0.4.0) - 2026-12-03

### Added

- *(installers)* add optional 7z archive installer

### Fixed

- *(installers)* use maintained sevenz-rust2 for 7z extraction

## [0.3.2](https://github.com/hushink/larder/compare/larder-blocking-v0.3.1...larder-blocking-v0.3.2) - 2026-12-03

### Added

- add batch upgrades and harden elevated handoffs

### Other

- Merge branch 'main' into feat/upgrade-many

## [0.3.1](https://github.com/hushink/larder/compare/larder-blocking-v0.3.0...larder-blocking-v0.3.1) - 2026-12-02

### Added

- add elevated upgrade suspend and resume API

## [0.3.0](https://github.com/hushink/larder/compare/larder-blocking-v0.2.0...larder-blocking-v0.3.0) - 2026-12-02

### Other

- release v0.3.0

## [0.2.0](https://github.com/hushink/larder/compare/larder-blocking-v0.1.1...larder-blocking-v0.2.0) - 2026-12-02

### Added

- *(blocking)* expose the tracing feature
- *(blocking)* mirror the batch elevation API
- *(blocking)* mirror install_many and recovery APIs

### Other

- refresh NOTICE files for the tracing dependency

## [0.1.0](https://github.com/hushink/larder/releases/tag/larder-blocking-v0.1.0) - 2026-11-29

### Added

- initial larder workspace

### Other

- Merge branch 'main' into deps/fs4-1.1
- replace fs4 with std file locks
- Merge branch 'main' into deps/minisign-verify-0.3
- bump minisign-verify to 0.3
- Merge branch 'main' into deps/winreg-0.56
- Merge branch 'main' into deps/winreg-0.56
- Merge main into deps/rustcrypto-0.11
- bump winreg to 0.56
- bump sha2 to 0.11 and hmac to 0.13
- bump lzma-rust2 to 0.26
- normalize license notices to LF and drop temporary CI job
