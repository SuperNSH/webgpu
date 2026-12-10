# AGENTS.md

Goal: a 1:1 Native Shell (NSH) port of [react-native-webgpu](https://github.com/wcandillon/react-native-webgpu), at
commit [`cd04f33`](https://github.com/wcandillon/react-native-webgpu/tree/cd04f33) (package in `packages/webgpu`,
example app in `apps/example`). This repository is `github.com/SuperNSH/webgpu`. The plan, API inventory and phase
log are in [docs/PLAN.md](docs/PLAN.md); the area owners are in its "Ownership" section.

Hard rules for humans and coding agents in this repo.

- Never build, test or run Docker, emulators or simulators on a developer's machine. GitHub Actions compiles and
tests everything. Commit, push to `master`, and read the results with `gh run`.
- Commit small changes, each with a short conventional message and no attribution lines.
- Comments are 1-2 lines and state a non-obvious constraint. Never narrate the next line.
- Docs read like a competent human wrote them: direct, concrete, no marketing filler.
- Dead code is deleted. No speculative abstractions.
- The main branch is `master`.
- This is an **nshm**: a Rust crate with `#[native_module("nsh-webgpu/native")]` plus TSX exports in an `nsh.json`
  beside its `Cargo.toml`, at the repository's root. Platform views come from `#[native_components(<platform>)]`; no
  third-party frameworks are linked into NSH, system frameworks go through `objc2` / `windows` / `jni`.
- NSH is the release **0.9.0**; every `nsh-*` crate comes from crates.io at `0.9.0`. Read NSH's source at the tag
  `v0.9.0`, or in Cargo's registry (`cargo metadata --format-version 1` gives the path).
- GPU backend: `wgpu` 29 (the version NSH itself uses), standing in for Dawn. WebGPU in Rust, so the JS API maps
  onto wgpu calls almost one to one.
- Stay inside this checkout. Do not write to any other repository. Do not run `killall`, `shutdown-all`,
  `erase-all`, `kill-server`, and never kill a process you did not start. Simulators/AVDs you create are named
  `nsh-webgpu-*`.
- Fidelity: match the reference's exported names, signatures, prop names, defaults and error behaviour. Where NSH or
  wgpu cannot do something, keep the name, make it throw/reject with a clear `ERR_WEBGPU_UNSUPPORTED` message, and
  list it in `docs/parity.md` with the reason. Never silently drop an export.
- Every claim of "works" carries evidence: the command and its output saved under `docs/evidence/<area>/`, with home
  directories written as `~`. Look at every PNG you save. Keep evidence small (summaries, not multi-megabyte logs;
  PNGs downscaled to 800 px). A claim without evidence is reported as unverified.
- Licences: code or data copied or adapted from elsewhere is listed in [NOTICE.md](NOTICE.md) (and, for the gallery,
  `examples/demo/LICENSES.md`) with its source and licence before it lands.

## Releasing

Add a `## [X.Y.Z] - YYYY-MM-DD` entry at the top of `CHANGELOG.md` and push to `master`. The Changelog Release workflow
bumps the version, tags `vX.Y.Z`, creates the GitHub release with that entry as its notes and publishes `nsh-webgpu` to
crates.io. Do not bump versions or push tags by hand. A crates.io version cannot be replaced, so CI must be green before
the entry lands. To finish a release that stopped halfway: `gh workflow run changelog-release.yml`, or
`gh workflow run publish.yml -f tag=vX.Y.Z` for an older tag. CI's `demo` job still packages `examples/demo` on every push
to `master` and replaces the `latest` GitHub release. Record user-visible changes under `## [Unreleased]`.
