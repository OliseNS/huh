# Changelog

All notable changes to `huh` are documented here. `huh -u` prints the
section for the version it installs.

## [1.2.1] - 2026-12-31

### Added

- `huh -u` now prints the changes in the new version after updating.

## [1.2.0] - 2026-12-31

### Added

- `HUH_SEARCH` environment variable (`auto`, `on`, or `off`) to set the
  search mode for the current shell.
- `huh --clear` command to delete the saved conversation.

## [1.1.1] - 2026-12-31

### Fixed

- Answers stay kept (with a warning) when a provider sends a stream
  error after the answer content, instead of failing the whole request.

## [1.1.0] - 2026-12-31

### Added

- Model picker: run `huh -m` with no name to pick a model from the
  models listed on OpenRouter instead of typing its exact ID.
- `huh --models [filter]` lists matching models, or picks and saves
  your default model when run interactively with no filter.

## [1.0.0] - 2026-12-31

### Added

- `huh -u` updates to the latest GitHub release binary from any install
  method, verifies its checksum, and reports the version it installed.
  It skips the download when you are already on the latest version.

### Fixed

- Forced web search (`-s`) failing with HTTP 400 from every provider.
