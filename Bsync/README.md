# Bsync

Local-first document replication for .NET and Blazor: local writes that never wait for the network,
change tracking, retry-safe push, checkpointed pull and pluggable conflict resolution.

> **Status:** `0.5.0` is published on NuGet; release qualification remains open. This branch targets
> unreleased `0.6.0`; development artifacts require unique preview suffixes. Pre-1.0: minor versions may
> break. What is released, tested and where: [Status](#status). Targets `net10.0`.

## Status

This section is the single source of truth for release and verification status; other documents link here.

- **Capabilities continuation.** The unreleased 0.6.0 source adds encryption-use admission, indexed browser capacity
  accounting, experimental multipart transport/S3 recipe, atomic package sets and public SQL Server workflow/Change
  Tracking helpers. [Implementation and remaining gates](https://github.com/msynk/Bsync/blob/7a49dafad358240c7d1fd1afe0bcd08e51bfafee/docs/review/capabilities-closure-2026-10-26.md) distinguish
  local tests from production qualification. The [remaining implementation audit](https://github.com/msynk/Bsync/blob/7a49dafad358240c7d1fd1afe0bcd08e51bfafee/docs/review/capabilities-remaining-implementation-2026-10-26.md)
  covers raw browser streaming, optional package children, isolated capture generations and Apple download callbacks.
  Native qualification, independent crypto review and hosted release gates remain open.

- **Packages.** Six packages were downloaded at `0.5.0` from NuGet.org on 2026-10-24: `Bsync`, `Bsync.Blazor`,
  `Bsync.Storage.Sqlite`, `Bsync.Server.AspNetCore`, `Bsync.Server.PostgreSql` and `Bsync.Server.SqlServer`.
  All declare commit `7a5169b3df212a99f128f4d55ecb80bc483ababc`; [archive inventory and B01 evidence](https://github.com/msynk/Bsync/blob/7a49dafad358240c7d1fd1afe0bcd08e51bfafee/docs/review/capabilities-b01-2026-10-24.md)
  distinguish publication from qualification. Distributed symbol/source verification and clean tagged provenance remain open.
  The unreleased 0.6.0 adds `Bsync.Attachments` and `Bsync.Offline` (split from `Bsync`), `Bsync.Server.EntityFrameworkCore`
  and the platform package `Bsync.Maui`.
  The [0.4.0 archive hashes and repair evidence](https://github.com/msynk/Bsync/blob/7a49dafad358240c7d1fd1afe0bcd08e51bfafee/docs/review/gap-closure-2026-10-17.md) remain historical evidence.
  The older 0.2.0 source-provenance mismatch remains unresolved; see its [historical inventory](https://github.com/msynk/Bsync/blob/7a49dafad358240c7d1fd1afe0bcd08e51bfafee/docs/review/release-baseline-2026-10-16.md)
  and [release validation](docs/guide.md#release-process). `Bsync.Testing` is now in `Bsync`
  (namespace unchanged). `Bsync.Storage.Sqlite` covers plain and encrypted (SQLCipher)
  replicas and leaves the native SQLite library to the application. S3 blob storage and the MAUI helpers are recipes
  in the samples, not packages ([attachments](docs/guide.md#attachments-and-managed-content), [MAUI](docs/guide.md#maui-and-native-background)).
  Changes are listed in [CHANGELOG.md](CHANGELOG.md).
- **Versioning.** Pre-1.0: a minor release may break the public API or behaviour, a patch release never does
  ([compatibility policy](docs/architecture.md#compatibility-policy)).
- **Authorities.** Durable: PostgreSQL (`Bsync.Server.PostgreSql`, released) and SQL Server
  (`Bsync.Server.SqlServer`; source verified on SQL Server 2025 LocalDB). The in-memory authority is for tests
  and samples.
- **Stores.** SQLite on native hosts, IndexedDB in browsers; in-memory for tests.
- **Offline orchestration.** Account lifecycle, durable transfer jobs, pinned cache budgets,
  immutable packages, bounded encrypted blob envelopes, workflow recovery, derived read-model generations and optional native scheduler recipes are present in 0.4.0. The 0.5.0 source adds automatic plaintext repair, account composition,
  protected metadata, owned read-model cleanup, experimental chunked encryption and integration hosts.
  [Gap-closure implementation and remaining qualification](https://github.com/msynk/Bsync/blob/7a49dafad358240c7d1fd1afe0bcd08e51bfafee/docs/review/gap-closure-local-qualification-2026-10-19.md) distinguish tested behavior from external gates. See
  [managed content](docs/guide.md#attachments-and-managed-content), [account maintenance](docs/guide.md#accounts-local-unlock-and-maintenance), [recoverable work](docs/guide.md#intents-and-recoverable-work),
  [local unlock](docs/guide.md#accounts-local-unlock-and-maintenance), [native background recipes](docs/guide.md#maui-and-native-background), and the [implementation plan](docs/implementation-plan.md). This is not a claim that all roadmap work or native
  background qualification is complete.
- **Evidence.** Hosts, versions and test runs are recorded in [docs/guide.md#support-matrix](docs/guide.md#support-matrix),
  including what has *not* been run (Android, iOS, Mac Catalyst, native Safari). Most runs so far used one
  Windows machine.
- **CI.** The [Bsync workflow](../.github/workflows/bsync.yml) runs on every change under `Bsync/`: unit tests on Windows, Linux
  and macOS (with the encrypted SQLite store); the PostgreSQL authority on Linux; the SQL Server authority and the
  tasks sample on Linux, with an S3-compatible server; browser and WPF tests on Windows; pack, plus a build and test of
  consumers that reference only the packed packages. Its current state is in the support matrix.
- **Roadmap.** [docs/implementation-plan.md](docs/implementation-plan.md).

## Quick start

```csharp
// Server
builder.Services.AddBsyncServer(bsync => bsync.UsePostgreSql(dataSource).AddCollection<Note>("notes", NotesJson.Default));
app.MapBsync(http => http.User.FindFirst("tenant")?.Value);

// Blazor WebAssembly client
builder.Services.AddBsync(bsync => bsync
    .UseHttp(new Uri(builder.HostEnvironment.BaseAddress))
    .UseIndexedDb()
    .AddCollection<Note>("notes", NotesJson.Default));

// Any component
@inject ISyncCollection<Note> Notes
await Notes.SaveAsync(new Note { Title = "Works offline" });
```

Writes commit locally and never wait for the network; one tab replicates in the background, pushes retry safely, pulls
resume from a checkpoint, and conflicts are kept for a decision instead of being overwritten. Native apps use
`UseSqlite(folder)` instead of `UseIndexedDb()`.

## Documentation

- [Getting started](docs/getting-started.md) for each host: Blazor WebAssembly, Blazor Server and Auto, MAUI, WPF and
  console, ASP.NET Core with PostgreSQL or SQL Server.
- [Concepts](docs/concepts.md): what is guaranteed and how replication works.
- [Guide](docs/guide.md): attachments, recovery, observability, upgrades, benchmarks and the
  [support matrix](docs/guide.md#support-matrix).
- [Protocol specification v1](docs/protocol.md), [architecture decisions and invariants](docs/architecture.md), the
  [implementation plan](docs/implementation-plan.md) and the [CHANGELOG](CHANGELOG.md).

## License

MIT. See [LICENSE](LICENSE).
