# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [ 0.6.0 - 2027-01-02]

Guarantee API compatibility with paperless ngx version 3.6.3

### Changed
- updated paperless api client crate to version 6.3.1

### Added
- add debug log output when processing a webhook requests exits early

## [ 0.5.2 - 2027-01-01]

Pure rust dependency updates, latest llama.cpp version

Paperless Verion support note: This release is guaranteed to work fully with paperless `v2.20.15` … newer `v3.x` version will mostly work but automatic workflow creation
might not, due to paperless-ngx api changes. Paperless-ngx api is unstable and not versioned according to semver, so support is provided on a best effort basis.

## [ 0.5.1 - 2026-10-20]

### Added
- added periodic workflow sync background task that keeps auto generated custom field workflows in sync with paperless, interval configurable via `workflow_sync_interval_seconds`
- added `auto_enable_workflows` config option to enable auto generated workflows immediately

### Fixed
- fixed bugs with weired paperless API value serialisation and deseralisation
- fixed targeted custom field endpoint not being enabled
- fixed bug with targeted custom field filling removing other custom field values

## [ 0.5.0 - 2026-07-27]

### Added
- added api endpoint to for targeted custom field filling #17
- added a way to automatically configure workflows for all supported custom fields, need to be enabled by user explicitly #20
- updated token sampling and context management to be grammar aware and only let the model generate non deterministic parts of the output
- updated benchmarking to track token generation performance statistics
- add script to evalute token generation stats and compare models
- optimized llama.cpp sampling chain for backend acceleration -> more tokens per second

### Changed
- Changed default model shipped with paperless-llm-workflow to gemma-4-e4b (best performing model with token injection and llama.cpp with proper gemma support)
- updated README and created dedicated docs for different topics

### Fixed
- fixed bug that prevented benchmark continuation for unfinished models

## [ 0.4.0 - 2026-06-19]

### Added
- added error tag configuration to enable commuicated processing failues as tag state to paperless instance relevant issue #5 
- support for longtext custom_field types
- added feature flag to build with `rocm` compute backend
- added api field to custom field filling endpoint to easily exclude custom fields from being filled
- webhook endpoint to enable title suggestion feature request #2

### Fixed
- more robust fetching of custom_field types in case of newly added custom field types
- truncate string custom_field values to 128 chars
- fix error tag enable flag config priority 
- gracefully handle more types of llama cpp errors

## [0.3.4 - 2026-05-14]

### Fixed 
- container build to include nvidia libraries

## [0.3.3 - 2026-04-07]

### Changed
- Changed default model shipped with paperless-llm-workflow to qwen3 4b (best performing model according to benchmarks)

### Added
- Expand command line argument to include all configuration keys
- Added cmd flag to continue benchmarking for a previous run (using same documents for new models)
- Added benchmarking feature flag, full benchmarking command with interactive progress tui

### Fixed
- latest llama-cpp-rs bindings with updated token generation functions and sampling pipeline improvements

### Removed
- Obsolete correspondent suggest configuration option

## [0.3.2 - 2025-12-08]

### Added
- Configuration option to set llm maximum context window

### Changed
- Changed default model shipped with paperless-llm-workflow to ministral 8b base (smaller model with better results)

### Fixed
- increase default num gpu layers to 1024 for better performance with gpu
- updated llama-cpp bindings to version b7314 2025-12-07

## [0.3.1] - 2025-11-26

### Added
- new api endpoint to enable decision based workflows

## [0.3.0] - 2025-11-25

- Rename Project to `paperless-llm-workflows`

### Added
- Added openapi specs for workflow trigger server endpoints
- Added `next_tag` parameter to Webhook endpoints, allowing better workflow stages
- Changed Architecture to receive webhooks to trigger document processing
- decouple sending updated documents to paperless from llm processing pipeline
- feature correspondent suggestion, let this software suggest correspondents

### Fixed
- better error handling for model generation errors
- support bigger context windows for larger documents
- better model sampling pipeline, punish duplicate generations


## [0.2.1] - 2025-11-06

### Removed 
- disable generation of alternative value fields (currently unsed feature anyway)

## [0.2.0] - 2025-11-02

### Added
- better guiding of the model for `select` and `date` custom fields

## [0.1.2] - 2025-10-30

### Added
- expand documentation on containerized usage

### Fixed
- server configuration

## [0.1.1] - 2025-10-30

### Fixed
- do not tag documents when running in `dry-run` mode
- limit decimal for currency custom fields to 2 decimal places 

## [0.1.0] - 2025-10-29

Initial Release



