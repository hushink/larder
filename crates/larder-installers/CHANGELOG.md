# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.0](https://github.com/hushink/larder/compare/larder-installers-v0.6.0...larder-installers-v0.7.0) - 2026-12-05

### Other

- *(deps)* [**breaking**] update shaul to 4.1.0

## [0.6.0](https://github.com/hushink/larder/compare/larder-installers-v0.5.2...larder-installers-v0.6.0) - 2026-12-03

### Other

- *(deps)* update shaul to 3.0.1

## [0.4.0](https://github.com/hushink/larder/compare/larder-installers-v0.3.2...larder-installers-v0.4.0) - 2026-12-03

### Added

- *(installers)* add optional 7z archive installer

### Fixed

- *(installers)* use maintained sevenz-rust2 for 7z extraction

## [0.3.0](https://github.com/hushink/larder/compare/larder-installers-v0.2.0...larder-installers-v0.3.0) - 2026-12-02

### Other

- make extensible public structs non-exhaustive

## [0.2.0](https://github.com/hushink/larder/compare/larder-installers-v0.1.1...larder-installers-v0.2.0) - 2026-12-02

### Added

- *(core)* stage archive installs before moving them into place
- *(installers)* reject zip bombs and extract off the async runtime

## [0.1.0](https://github.com/hushink/larder/releases/tag/larder-installers-v0.1.0) - 2026-11-29

### Added

- initial larder workspace

### Other

- bump minisign-verify to 0.3
- Merge main into deps/rustcrypto-0.11
- bump sha2 to 0.11 and hmac to 0.13
- bump lzma-rust2 to 0.26
- normalize license notices to LF and drop temporary CI job
