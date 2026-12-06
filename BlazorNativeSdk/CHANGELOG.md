# Changelog

## Unreleased

### Moved into bitlabs

- The project moved into the `BlazorNativeSdk/` folder of the [bitlabs](https://github.com/bitfoundation/bitlabs)
  repository, with every file its former repository tracked. Package `PackageProjectUrl` points to `https://github.com/bitfoundation/bitlabs/tree/main/BlazorNativeSdk`,
  and `RepositoryUrl` to `https://github.com/bitfoundation/bitlabs`.
- Bit Foundation is the author and copyright holder: `LICENSE`, the `Authors`, `Company` and `Copyright` of every
  package, and the publisher of the MAUI demo's Windows package manifest.
- CI is the BlazorNativeSdk workflow (`.github/workflows/blazornativesdk.yml` at the repository root), which runs on
  every change under `BlazorNativeSdk/`. It keeps the jobs of the former `ci.yml` (portable packages on Linux, Windows
  and macOS; the full solution with the Windows and WPF tests on Windows; the mobile adapters on macOS; pack). The
  multi-command build and test steps now run in bash on every OS, so a failing command on Windows fails the step.
  The packages artifact is `blazornativesdk-packages` and includes the symbol packages.
- Packages built in CI set `ContinuousIntegrationBuild`, for deterministic source paths.
- Whether a project is a package (documentation file, packable) is decided by its path relative to the
  `BlazorNativeSdk` folder, so a clone under a path that contains a `src` folder no longer turns tests and demos into
  packages.

### Added

- First preview (0.1.0-preview.1): the Abstractions, Core, Browser, Android, iOS, Windows, Desktop, MAUI, WPF and
  Testing packages, the demo apps for WebAssembly, Blazor Server, .NET MAUI and WPF, and the documentation in `docs`.
