# Bsync: plan to prepare the move into bitplatform

- **Prepared:** 2026-12-06.
- **Sources reviewed:** bitlabs `23f5f66` (this folder), bitplatform `develop` at `ccecc1a2ed`
  (`src/CLAUDE.md`, `src/Utilities/CLAUDE.md`, `src/Bit.Build.props`, the utilities Bsqlite, BlazeDb, Bcrdt,
  Belemetry, Blex, BbScanner and Bheadless, `.github/workflows`), and bitfabric `40dcfa2`
  (`src/Boilerplate/Bit.Boilerplate`, the consumer whose offline feature Bsync must serve).
- **Target:** `src/Utilities/Bsync` in [bitfoundation/bitplatform](https://github.com/bitfoundation/bitplatform), shipped
  as the `Bit.Bsync.*` packages at the shared bitplatform `ReleaseVersion`.
- **Status:** in progress. Section 2 decisions follow their recommendations unless noted; see [Progress](#progress).

This plan is separate from the [implementation plan](implementation-plan.md), which tracks the product road to 1.0.
This plan covers only what must change so that Bsync (1) follows every bitplatform convention from its first commit
there and (2) is ready to replace CommunityToolkit.Datasync in the Boilerplate template's offline feature. The template
changes themselves happen later, after the port. Item ids (`Q1`, `N3`, ...) are stable; reference them in commits.

---

## 1. Principles

1. **Break things in bitlabs, move them when green.** The renames, file splits and test-framework migration land here,
   where the existing CI (`.github/workflows/bsync.yml`) still proves nothing regressed. The move itself should be a
   copy plus build integration, not a rewrite.
2. **Rename code, never data.** Type and namespace names change. Strings that are written to disk, IndexedDB, SQL
   tables, HTTP headers or crypto contexts do not (section 4, N6). A blind search-and-replace of `Bsync` would make
   every existing replica unreadable.
3. **One public API break, done once.** The package rename to `Bit.Bsync.*` already breaks every consumer. Every
   other API-shaping change this plan needs (section 8) lands before the first `Bit.Bsync` prerelease, so consumers
   such as Boilerplate do not have to migrate twice.
4. **Evidence over claims.** Each item has a "done when" check that can be run. Section 11 is the final verification.

---

## Progress

| Item | State | Notes |
|---|---|---|
| A1 | Done | Links replaced by plain references to the archived records at source commit `7a49daf`. `scripts/baselines/published-0.5.0-packages.json` keeps the repository URL the published 0.5.0 packages declare (recorded evidence, not a link to follow); the file goes away with T5. |
| A2 | Done (local) | Recorded in the appendix. The PostgreSQL and SQL Server suites were not run locally (no credentials; LocalDB fails to start on this machine); their discovered test lists were compared instead. |
| A3 | Done | `src/Tests/Bsync.Tests/FrozenIdentifierTests.cs` (41 literals); verified to fail when a literal changes. |
| T1 | Done in bitlabs | xunit 2.9.2 replaced by MSTest 4.5.3 in all six test projects. The `MSTest` metapackage still carries `Microsoft.NET.Test.Sdk`, so the bitlabs workflows run unchanged (`--logger trx`, `--filter`, `--blame-hang-timeout`); `EnableMSTestRunner`/`OutputType Exe` are switched on at the move (T2), where `global.json` selects Microsoft.Testing.Platform. Shared helpers: `src/Tests/Shared/TestSupport.cs` (`TestRows<...>` for data rows, `AssertEx.All`, `AssertEx.DictionaryEqual`). xunit collections became `[DoNotParallelize]`; class and collection fixtures became `[ClassInitialize]`/`[ClassCleanup]` and a shared `BrowserFixture` stopped in `[AssemblyCleanup]`; skip attributes became `ConditionBaseAttribute` subclasses (`*ConditionAttribute`). Every discovered test list matches the xunit one. |
| T1 verification | Done | `Bsync.Tests` 1,133/1,133, `Bsync.Tests.SqliteEncrypted` 39/39 and `Bsync.PackageConsumer.Tests` 238/238 (against locally packed `0.6.0-t1local` packages) pass. The browser/WPF suite builds and lists the same tests but was not run to the end locally (stopped for lack of memory); run it in the hosted `bsync.yml` before Phase B. Two follow-ups surfaced by the migration: `SessionLifetimeTests.SessionJoinsLateHintAndDisposesIteratorWithoutConsumingMoreItems` failed once in about eight full runs (`afterYield` was 1), so it is timing-sensitive under MSTest's scheduling and needs a look; and `EncryptedStoreTests.cs:107` compares `SchemaVersion` with itself, a no-op assertion carried over from the xunit source that MSTest now reports (MSTEST0032), left visible on purpose. The consumer feed key in `src/Tests/PackageConsumers/nuget.config` is now `bsync-packages`, because a developer configuration that disables its own `local` source also disabled this one. The browser/WPF suite ran to the end on 2026-12-07 (see Full verification). |
| Q1, Q2 | Confirmed | Naming rule, registration classes and the endpoint entry points (decision 3: `MapBitBsyncAdmin`, `MapBitBsyncCollection(s)`, `MapBitBsyncBlobs`, `MapBitBsyncMultipartUploads` in `BitBsyncServerAspNetCore`) confirmed on 2026-12-06. |
| N1 | Done | Every library file declares `namespace Bit.Bsync;` (503 files; the `IsExternalInit` polyfill keeps `System.Runtime.CompilerServices`). Every package `.csproj` sets `<RootNamespace>Bit.Bsync</RootNamespace>`; tests, samples and tools moved to `Bit.Bsync.*` namespaces and root namespaces (`Bit.Bsync.Tests`, `Bit.Bsync.Samples.*`, ...), including Razor `@using`/`@namespace` and XAML `x:Class`/`clr-namespace`. The old-version fixtures (`Bsync.Fixtures.*`) are untouched: they compile against published 0.x packages. |
| N2 | Done | `Unsubscriber` existed twice with identical code; the copy in `Bsync.Blazor` was deleted and Blazor uses the core `BsyncUnsubscriber` through the existing `InternalsVisibleTo`. A whole-library scan finds no duplicate type names. |
| N3 | Done | Applied with a Roslyn rewriter that binds every reference (declarations, references, attributes, crefs, `nameof`, qualified names, `global::`), then the merged registration classes became `partial`. 485 top-level types, all `Bsync*`/`IBsync*`/`BitBsync*`. The five endpoint entry points are public wrappers in `BitBsyncServerAspNetCore.Endpoints.cs`; their implementations (`BsyncAdminEndpoints`, `BsyncBlobEndpoints`, `BsyncMultipartEndpoints`) became internal, and `BsyncEndpoints` stays public for its constants. System.Text.Json source-generated property names follow the type names (`Default.AccountDeletionJournal` became `Default.BsyncAccountDeletionJournal`). |
| N4 | Done | One top-level type per file, named after it (504 library files): partial parts as `<Type>.<Part>.cs`, generic twins as `<Type>{T}.cs` (`BsyncIndex{TDocument}.cs`, `BsyncIndex{TDocument,TValue}.cs`), registration classes as `BitBsync.cs`, `BitBsync.LocalCollections.cs`, `BitBsyncBlazor.cs`, `BitBsyncBlazor.ServerCollections.cs`, `BitBsyncServerAspNetCore.cs`, `.WorkflowWorkers.cs`, `.Retention.cs`, `.Endpoints.cs`, and so on. 673 using directives made unused by the split were removed (CS8019); 263 redundant `Bit.Bsync.` qualifiers were removed. |
| N5 | Done | Generator strings (`Bit.Bsync.BsyncDocumentAttribute`, `global::Bit.Bsync.*` in generated code), messages, XML-doc code spans, test snippets, README and docs (except the CHANGELOG, the implementation plan and the "Upgrading between versions" notes of the released 0.1-0.5, which record past versions under their own names; the notes for the unreleased 0.6.0 use the new names, since 0.6.0 ships as `Bit.Bsync`). Generated member names on user types (`SyncClone`, `SyncIndexes`, `SyncCollection`, `SyncMergeOptions`) keep their names: members are not renamed. `_content/Bsync.Blazor/...` paths change with the package rename at the move (K9). |
| N6 | Holding | `FrozenIdentifierTests` passes after every step: no stored, wire or telemetry string changed. |
| N7 | Done | `src/Tests/api/*.txt` regenerated. Translating the old baselines through the rename map leaves only the intended differences: the three endpoint implementation classes are no longer public, and the JSON context properties follow the type names. |
| N8 | Done | The conformance kit is its own project and package `Bsync.Testing` (`Bit.Bsync.Testing` at the rename), built on the public API only (no `InternalsVisibleTo`), with its own API baseline; test projects and `Bsync.PackageConsumer.Tests` reference it; the bitlabs pack lists, `scripts/release.py` and `Bsync.PackageVerifier` count ten packages. |
| N9 | Done | Every package-to-package `InternalsVisibleTo` was removed one at a time: five were unused and are gone; eight are required and stay, listed with the internals they use in [engineering/internals-visible-to.md](engineering/internals-visible-to.md). |
| N10 | At the move | bitplatform's `.editorconfig` (UTF-8 with BOM, braces) is applied with `dotnet format` once the files are in bitplatform. |
| K1 | Done | Libraries, `Bsync.Testing` and the unit/integration test projects (and their crash hosts) target `net11.0;net10.0`; every framework-versioned dependency has a range per framework (net10 floor kept at the patched version Bsync pinned, so NuGet audit still passes; net11 takes `[11.0.0,12.0.0)`; Npgsql `[11.0.0,12.0.0)`). `Bsync.Tests` 1,137/1,137 and `Bsync.Tests.SqliteEncrypted` 39/39 pass on both frameworks. .NET 11 adds analyzer BL0016 (JS interop outside try/catch), suppressed in `Bsync.Blazor` as `Bit.Build.props` does. Samples, tools, the browser tests and the package consumers stay on `net10.0`. The bitlabs workflows install the 10.0 and 11.0 SDKs and write one TRX file per framework. |
| K5 | Done | Generator as in BlazeDb: `TreatAsLocalProperty="TargetFrameworks"`, Roslyn 4.8.0, `IsAotCompatible=false`, `AnalyzerReleases.Shipped.md`/`Unshipped.md` listing BSYNC001 to BSYNC005 (category `Bsync`, kept per Q3). The packed `Bsync` carries it in `analyzers/dotnet/cs`. |
| K6 | Done | `Scripts/bit-bsync-*.ts` (strict TypeScript; types are mostly `any` for now, a follow-up can tighten them) compiled by tsc and minified by esbuild in Release into `wwwroot/bit-bsync-*.js` with Bsqlite's MSBuild targets (TypeScript 7.0.2, esbuild 0.28.2); generated files and `node_modules` are git-ignored. Release output is 34.5 KB (was 73.6 KB). Module paths are `_content/Bsync.Blazor/bit-bsync-*.js`. 139/139 IndexedDB browser tests pass in Chromium, Firefox and WebKit on the compiled output; the Node lock test strips the types itself. The frozen-identifier test scans the `.ts` sources and also guards the Web Locks prefixes `bsync-cache/`, `bsync-account/` and the `BsyncStoreError` name. |
| K7 | Done | `Bsync.Maui` builds `net11.0;net10.0` plus Android, iOS and Mac Catalyst for both by default (Android only on Linux; `-p:BsyncMauiPlatforms=false` opts out; the bitlabs workflows opt out because their runners have no MAUI workloads). The .NET 11 Android SDK requires API 24 (was 23). iOS/Mac Catalyst 27 obsolete the synchronous `BGTaskScheduler.Submit`; 27+ uses the completion handler. All targets build except `net11.0-android` on this machine, which lacks the Android API 37 platform (`dotnet build -t:InstallAndroidDependencies`); device runs remain gate G2. |
| K8 | Done | `Bsync.Storage.Sqlite` ships no native library, so there is nothing to strip from browser builds and no `buildTransitive` file is needed. Plain SQLite is tested with SQLitePCLRaw 2.1.12 (`net10.0`) and 3.0.5 (`net11.0`); the encrypted store with `SQLitePCLRaw.bundle_e_sqlcipher` 2.1.11, which has no 3.x release, resolves against the 3.0.5 core on `net11.0` and passes all 39 encrypted cases there. If a future 3.x core breaks it, SQLite3 Multiple Ciphers (`SQLite3MC.PCLRaw.bundle`, MIT, built on SQLitePCLRaw 3) in its SQLCipher-compatible mode is the replacement to evaluate. |
| K9 | Done | Package set: `Bsync`, `Bsync.Testing`, `Bsync.Attachments`, `Bsync.Offline`, `Bsync.Blazor`, `Bsync.Storage.Sqlite`, `Bsync.Maui`, `Bsync.Server.AspNetCore`, `Bsync.Server.EntityFrameworkCore`, `Bsync.Server.PostgreSql`, `Bsync.Server.SqlServer` (renamed to `Bit.Bsync.*` at the move). Descriptions no longer cite plan items. |
| K2, K3 | At the move | They need `Bit.Build.props` and bitplatform's signing key. |
| Phase B verification | Done | Solution builds with 0 errors (1 known warning, below); also the MAUI platform builds (`net10.0-android`, `net10.0-ios`), the Android, Apple and MAUI samples and every tool. `Bsync.Tests` 1,133/1,133 and `Bsync.Tests.SqliteEncrypted` 39/39 pass; PostgreSQL 79, SQL Server 157 and Browser 199 tests are discovered as before. Package consumers were rebuilt against freshly packed packages (`0.6.0-b1local`): `Bsync.PackageConsumer.Tests` 238/238. `Bsync.PackageConsumer.Migration` builds the same scenario against two package generations, so it now keeps the published-0.5.0 source in `Published050/Program.cs` next to the current `Program.cs` (selected by `BsyncNewFeatures`). Flaky under load: `SessionJoinsLateHintAndDisposesIteratorWithoutConsumingMoreItems` (as before) and, once right after a build, two process-kill tests that pass on every rerun. |
| A4 | Done | No open branch or pull request touches `Bsync/` (checked 2026-12-07). |
| T1 follow-ups | Done | `SessionJoinsLateHintAndDisposesIteratorWithoutConsumingMoreItems` released the hint before the stop was guaranteed to be requested (`StopAsync` can wait for the lifecycle lock first); it now waits for the stop's cancellation, the case it is about. `EncryptedStoreTests` compares the encrypted file's real `user_version` with `SchemaVersion` instead of `SchemaVersion` with itself (MSTEST0032 gone). |
| K4 | Done in bitlabs | `Bsync.Server.PostgreSql` and `Bsync.Server.SqlServer` set `IsAotCompatible` and build without trim or AOT warnings; `Bsync.Server.EntityFrameworkCore` sets `IsAotCompatible=false` (reflection over the EF model). |
| O1 | Done (SQLite verified) | `BsyncEntityFrameworkSyncAuthority<TDocument, TContext>` keeps feeds, documents, receipts, access rows, head samples and meta as EF entities in the application's model (`bs_*` tables; not to be shared with the PostgreSQL or SQL Server authorities' tables), registered with `bsync.UseEntityFrameworkCore<TContext>()`. Portable write lock (an update of the feed row in the transaction), race-safe feed creation in a savepoint, caller transactions for publishers and the EF write handler. Declares every conformance capability; all 41 authority conformance cases and the D9/O3 EF cases pass on EF Core SQLite on both frameworks. Conformance on EF PostgreSQL and SQL Server is added to the database suites (CI only). MySQL is untested. |
| O2 | Done | EF authority: `modelBuilder.AddBitBsync()` adds its tables to the application's model, so migrations create them; the authority runs no DDL and names the fix when they are missing. PostgreSQL and SQL Server: `GetSchemaScript(fromVersion)` for `migrationBuilder.Sql(...)` and `createSchema: false` (or `CreateSchema = false`) to only check the version; tests prove the script builds the same schema as the bootstrap (database suites, CI only). |
| O3 | Done | `BsyncPublishingInterceptor` publishes mapped EF changes on a plain `SaveChangesAsync` in the save's transaction; replicated writes and `SaveChangesAndPublishAsync` are not published twice; a synchronous `SaveChanges` of a published row throws. Three cases in `EntityFrameworkConformance`, run on EF SQLite locally and on PostgreSQL and SQL Server in CI. |
| O4, O5 | Done | `BsyncEntitySet.GuidFormat`, non-canonical ids refused as `invalid-document`, `BsyncIds.NewGuid(format)`; `IgnoredMembers`, and concurrency tokens and store-generated values are never written from a document (`EntitySetMappingTests`). |
| O6 | Done | `AddCollection` overloads taking `JsonSerializerOptions` on the client and the server (`JsonOptionsCollectionTests`). |
| O7 | Done | A route prefix per client collection and per server route group; `MixedScopeTests` maps a user-scoped and a tenant-scoped group and refuses cross-scope reads and writes. |
| O9 | Done | `HostIntegrationTests`: `api/v1/sync` prefix, a policy on the group, and an application `HttpClient` whose handler refreshes after a 401 and resends. |
| O10, O12 | Covered by tests | `AccountSwitch` (a second account never sees the first one's replica) and `ServerCollectionScopesAndReadAuthorization` (server-connected collections per user and tenant). The recipes are documentation for the port (L5). |
| O8, O11, O13-O17 | At the move | O8 needs Bit.Bsqlite (in bitplatform); O11, O14 and O16 are documentation (L5, L6); O13 needs the bitplatform publish pipeline; O15 and O17 are optional. |
| Preparation verification | Done (local) | 2026-12-07: Release build of `src/Bsync.slnx` (`-p:BsyncMauiPlatforms=false`) with 0 warnings; `Bsync.Tests` 1,205/1,205 in three consecutive runs on both frameworks (two more timing-sensitive tests fixed: `StopJoinsGoalObservationBeforeClosingItsStore` had the same stop-before-release race, and `BurstsAreCoalesced` now has a 1-second window, enough for 20 saves on a busy machine); `Bsync.Tests.SqliteEncrypted` 39/39. The PostgreSQL and SQL Server suites, with the new EF-authority conformance and schema-script tests, build and are discovered but need `BSYNC_POSTGRES`/`BSYNC_SQLSERVER` (CI). |
| Full verification | Done (local) | 2026-12-07, against a local PostgreSQL 18 and SQL Server 2025 and packages packed as `0.6.0-prep122611`: `Bsync.Tests.PostgreSql` 136/136 and `Bsync.Tests.SqlServer` 212/212 (2 skipped: S3, LocalDB restore) on both frameworks, including the EF authority's conformance, the schema-script tests and the D9/O3 cases on both databases; `Bsync.Tests.Browser` 199/199 (Chromium, Firefox, WebKit, WPF; 14 minutes); `Bsync.PackageConsumer.Tests` 238/238, the Web consumer's publish and `--smoke`, the Workflows consumer on SQL Server, `check_http_compatibility.py` (4 cases against published 0.2.0) and `check_capabilities_migration.py` (published 0.5.0 upgrade and byte-preserving refusal). Two existing SQL Server tests (`CaptureGenerationTests` creating its database, `RemovalReachesReplicaWithoutReset`) timed out once while both database suites ran at the same time and passed on every rerun. A hosted `bsync.yml` run is still to be done when the branch is pushed. |

## 2. Decisions to take first

These choices change the work that follows. Each has a recommendation.

| Id | Decision | Recommendation |
|---|---|---|
| Q1 | Public type names under the prefix rule (`SyncSession`, `ISyncCollection`, `SyncState`, ...). | Drop the redundant `Sync` where the prefix already says it: `BsyncSession`, `IBsyncCollection`, `BsyncState`; otherwise prepend: `BsyncHlcTimestamp`. Write the full map once (N3) and review it before applying. |
| Q2 | Registration entry points. | Follow Bcrdt: static `BitBsync` (client: `AddBitBsyncServices`), `BitBsyncServer` (`AddBitBsyncServerServices`, `MapBitBsync`, `MapBitBsyncAdmin`), `BitBsyncBlazor`, `BitBsyncSqlite`, `BitBsyncPostgreSql`, `BitBsyncSqlServer`, `BitBsyncEntityFrameworkCore`, `BitBsyncMaui`. Builder methods (`UseHttp`, `UseIndexedDb`, `AddCollection`) keep their names. |
| Q3 | Meter, ActivitySource and logger category names (`Bsync`, `Bsync.Server`, `Bsync.WorkflowWorkers`, `Bsync.SyncSession`, ...) and metric tag names (`bsync.*`). | Keep them. `src/Utilities/CLAUDE.md` says these strings are not namespaces, and renaming them breaks existing dashboards. Document them in the README. |
| Q4 | Data compatibility with replicas and server tables written by Bsync 0.4/0.5/0.6. | Keep reading them (it costs only the frozen strings in N6 and the existing fixtures). State the guarantee in the README "Upgrading" section. |
| Q5 | Test framework. | MSTest (every bitplatform utility uses it, on Microsoft.Testing.Platform). See T1. |
| Q6 | Database-backed tests in bitplatform CI (PostgreSQL, SQL Server, S3-compatible store). No bitplatform workflow uses service containers today. | Ask the bitplatform maintainers to accept service containers in `ci.bsync.e2e.yml`. If refused, keep these suites runnable locally and on demand only (T4). |
| Q7 | What happens to `src/Tools`, the Python and Node scripts, the old-version fixtures and the package-consumer tests. | Keep what proves compatibility (fixtures, package consumers, as E2E). Port the checks that still matter to C# tests. Drop the bitlabs release tooling, which bitplatform's release pipeline replaces (T5-T8). |
| Q8 | Which server databases Boilerplate's offline feature supports (its default server database is Sqlite; it also offers MySql). | Add an EF Core authority that works on any relational EF provider (O1). The alternative is a template rule that `offlineDb` requires SqlServer or PostgreSQL. |
| Q9 | How many local databases a Boilerplate app has. Boilerplate already ships Bit.Bsqlite (wa-sqlite on OPFS in the browser, native SQLite in Hybrid). | Add a Bsync local store over Bit.Bsqlite (O8), so the app keeps one local database. IndexedDB stays as the dependency-free default. |
| Q10 | What happens to the published `Bsync.*` 0.x packages on NuGet. | Deprecate them on NuGet.org with an alternate package `Bit.Bsync` once the first `Bit.Bsync` prerelease is out. Never unlist without a replacement. |

---

## 3. Phase A: hygiene in bitlabs (before any rename)

| Id | Work | Done when |
|---|---|---|
| A1 | Remove the 21 links to the personal repository `github.com/msynk/Bsync` (README 6, CHANGELOG 5, `docs/implementation-plan.md` 1, `scripts/baselines/published-0.5.0-packages.json` 7, `src/Tests/Bsync.Tests/BaselineRegressionTests.cs` 1, `src/Tools/Bsync.ChunkBenchmark/README.md` 1). Either bring the referenced `docs/review/*` records over (bitlabs rule 7) or replace each link with a self-contained sentence. | `grep -r "github.com/msynk" Bsync` is empty. |
| A2 | Record the baseline: one green `bsync.yml` run, the test count per project (currently 826 `[Fact]`/`[Theory]`: Bsync.Tests 624, SqlServer 95, Browser 62, PostgreSql 31, SqliteEncrypted 9, PackageConsumers 5), and the API baselines in `src/Tests/api`. | The numbers are written in this file's appendix and used by T1 and N7. |
| A3 | Add a **frozen-identifier test** that asserts the exact value of every persisted or wire string in N6. A later rename that touches one fails this test. | The test exists, passes, and fails when any listed literal changes. |
| A4 | Freeze feature work on the 0.6.0 line except the items in this plan. Merge or close in-flight changes first. | No open feature branches touch `Bsync/`. |

---

## 4. Phase B: code rules of `src/Utilities/CLAUDE.md` (in bitlabs)

Scope: every project under `src/Bsync` (the packages). Tests, demos and samples are exempt from the prefix and
one-type-per-file rules but should still move to `Bit.Bsync.*` namespaces for consistency.

| Id | Work | Evidence today | Done when |
|---|---|---|---|
| N1 | **One namespace `Bit.Bsync`** for every type of every package, including the generator, MAUI, Testing and server packages. Set `<RootNamespace>Bit.Bsync</RootNamespace>` in every package `.csproj`. Extension-method classes live in `Bit.Bsync` too. | 26 namespaces: `Bsync`, `Bsync.Client` (41 files), `Bsync.Blobs`, `Bsync.Server`, `Bsync.Protocol`, `Bsync.Storage`, `Bsync.Testing`, `Bsync.Blazor.IndexedDb`, `Bsync.Storage.Sqlite`, `Bsync.Conflicts`, `Bsync.Server.AspNetCore`, `Bsync.Server.SqlServer.Workflows`, `Bsync.Server.SqlServer`, `Bsync.Maui`, `Bsync.Transport`, `Bsync.Server.PostgreSql`, `Bsync.Clocks`, `Bsync.Diagnostics`, `Bsync.Blazor.Components`, `Bsync.Blazor.Blobs`, `Bsync.Blazor`, `Bsync.Server.AspNetCore.Blobs`, `Bsync.Documents`, `Bsync.Server.EntityFrameworkCore`, `Bsync.Generators`; one polyfill stays in `System.Runtime.CompilerServices`. | Every package `.cs` file says `namespace Bit.Bsync;` (except the polyfill). |
| N2 | **Resolve name collisions** that merging namespaces and prefixing creates. | `Unsubscriber` exists in both `Bsync/Client/Unsubscriber.cs` and `Bsync.Blazor/Unsubscriber.cs`. `SyncIndex` and `SyncSubscriptions` each declare a generic and a non-generic type in one file (split into `<Type>.cs` and `<Type>{T}.cs`). Prefixing will create more pairs (for example `ISyncCollection` versus the existing `BsyncCollection`). | A script lists every top-level type name across all packages and finds no duplicates. |
| N3 | **Prefix every type with `Bsync`** (interfaces `IBsync...`) following Q1 and Q2. Generate a rename map (old full name, new name, public/internal) and review it before applying with Roslyn-based renames, not text replacement. | About 489 top-level types, about 423 public; 14 already start with `Bsync`. | The prefix script reports zero violations outside the exceptions (`BitBsync*` registration classes, nested types, polyfills). |
| N4 | **One type per file**, file named after the type; partial types as `<Type>.<Part>.cs`; generic twins as `<Type>{T}.cs`. | 72 of the 284 package files hold several top-level types; the largest are `Client/AccountLifecycle.cs` (12), `Client/LocalReadModel.cs` (11), `Blobs/Blobs.cs` (11), `Blobs/OfflinePackageManager.cs` (10), `Client/BackgroundWork.cs` (8), `Blobs/OfflinePackageSets.cs` (8), `Client/AccountMaintenance.cs` (8). | A script finds no file with two top-level types. Partial types already split (`SqliteLocalStore.Raw.cs`, `SyncCoordinator`, `ManagedBlobCache`, ...) are renamed to `<NewType>.<Part>.cs`. |
| N5 | **Strings that name code follow the rename.** | Generator constants `"Bsync.SyncDocumentAttribute"`, `"Bsync.SyncIndexedAttribute"`, `"Bsync.SyncMergeAsSetAttribute"`, `"Bsync.SyncMergeAsCounterAttribute"`, `"Bsync.ISyncEntity"` and the generated `...BsyncRegistration` class and its `global::` references (`Bsync.Generators/SyncDocumentGenerator.cs`); static asset paths `./_content/Bsync.Blazor/*.js` (5 call sites, renamed with the package to `_content/Bit.Bsync.Blazor/`); XML doc `cref`s; docs and samples (`using Bsync...`). | Generator tests pass against `Bit.Bsync` types; a published WebAssembly sample loads every module. |
| N6 | **Frozen identifiers: never renamed.** Guarded by A3. | Crypto context and format labels: `"Bsync.blob-envelope/2\0"`, `"Bsync.chunked/v2/capacity"`, `"Bsync.Encrypted.Generation.v2"`, `"Bsync.chunked/2/AES-256-GCM"`, `"Bsync encrypted blob cache v1"`, `"Bsync.EncryptedBlob/1"`, `"Bsync.encryption-use/v1\0"`, `"bsync-protected/1"` (Attachments). Stored keys: `"Bsync.ReadModel.Generation"`, `"bsync-rules:"`. Browser storage: IndexedDB names `bsync-blobs-<name>`, BroadcastChannel `bsync-peers-<name>`, Web Locks names, `"bsync:strict"`, `"Bsync:"` and `"Bsync:quota:"` markers in `wwwroot/*.js`. Wire: headers `Bsync-Protocol`, `Bsync-Schema`, protocol version values. Server: PostgreSQL tables `bs_*`, SQL Server default schema `bsync`. Generator diagnostic ids `BSYNC001...`. Telemetry names per Q3. | A3 passes after every rename commit. |
| N7 | **Regenerate the public API baselines** (`src/Tests/api/*.txt`, 3,344 lines; `BSYNC_UPDATE_API=1`) and review the diff: it must contain only renames and the intended changes of section 8. | The baseline diff is reviewed in the rename PR. |
| N8 | **Ship the test kit as its own package** `Bit.Bsync.Testing` (the bitplatform pattern: `Bit.Bcrdt.Testing`, `Bit.Bsqlite.Testing`), instead of the `Bsync.Testing` namespace inside the core package. Its types are prefixed too (`BsyncAuthorityConformance`, ...). | `Bit.Bsync` no longer contains conformance types; package consumers reference `Bit.Bsync.Testing`. |
| N9 | **Reduce cross-package `InternalsVisibleTo`.** `Bsync` exposes internals to 6 packages and `Bsync.Attachments` to 5 (22 entries in total, tests included). Under strong naming each one needs the public key (K3), and internals shared between packages break when versions mix. Make what packages need public (in a clearly named advanced type) or keep the entries deliberately. | Every remaining entry is listed and justified in `docs/engineering`. |
| N10 | **Apply bitplatform's code style.** `src/.editorconfig` asks for UTF-8 with BOM and `csharp_prefer_braces = true`; Bsync files are LF without BOM, braces "when multiline". Run `dotnet format` with bitplatform's `.editorconfig` after the move (style only, a separate commit). | `dotnet format --verify-no-changes` passes in bitplatform. |

---

## 5. Phase C: build and packaging (in bitlabs where possible, finished in bitplatform)

| Id | Work | Evidence today | Done when |
|---|---|---|---|
| K1 | **Target `net11.0;net10.0`** in every package; the generator stays `netstandard2.0`. Dependencies use a version range per framework, inline (bitplatform has no central package management): `Condition="'$(TargetFramework)' == 'net10.0'" ... Version="[10.0.0,11.0.0)"` and `[11.0.0,12.0.0)` for net11.0, as `Bit.Bsqlite.csproj` does. | Every package is `net10.0` only with exact pins: Microsoft.Extensions.* and ASP.NET Core 10.0.12, `Microsoft.Data.Sqlite.Core` 10.0.12, `Microsoft.EntityFrameworkCore.Relational` 10.0.12, `Npgsql` 10.0.3, `Microsoft.Data.SqlClient` 7.1.1, `System.Security.Cryptography.Pkcs` 9.0.21 (a security floor for SqlClient; re-check it for net11), `Xamarin.AndroidX.Work.Runtime` 2.11.2.1. Boilerplate defaults to net11.0 and EF Core 11; EF-10-built providers fail there ("Method not found"). | Both frameworks build, test and pack. |
| K2 | **Import `Bit.Build.props`** (`<Import Project="../../../Bit.Build.props" />`) and delete `src/Directory.Build.props` and `Directory.Build.targets`. Authors, copyright, license, icon, README packing, version and signing then come from bitplatform. bitlabs-only settings go away: `VersionPrefix 0.6.0`, per-project LICENSE, `snupkg` symbol packages (bitplatform packs the `.pdb` into the package), `NuGetAuditMode all` with audit warnings as errors (propose it to bitplatform separately if wanted). | Packages show `bit platform` authorship and `ReleaseVersion`. |
| K3 | **Strong naming.** `Bit.Build.props` signs every assembly. Each `InternalsVisibleTo` needs `PublicKey`: both keys between shipped assemblies, the repo key for tests (see `Bit.Bcrdt.csproj`). Test projects that see internals set `SignAssembly` with the repo `.snk`. Check that every dependency is strong-named (Npgsql, SqlClient, AndroidX, AWSSDK in samples); warning CS8002 is not suppressed. | Release build in bitplatform has no CS8002 or IVT errors. |
| K4 | **Trimming and AOT.** `Bit.Build.props` sets `IsAotCompatible=true` for every package, and bitplatform CI runs the trim analyzers (`CI=true`). `Bsync.Server.PostgreSql`, `.Server.SqlServer` and `.Server.EntityFrameworkCore` do not declare it today, and `SyncEntitySet` uses reflection over the EF model. Fix the warnings or set `IsAotCompatible=false` on server-only packages (precedent: `Bit.BlazeDb.EntityFrameworkCore`). Client packages must stay warning-free. | `dotnet build -c Release` with `CI=true` has no trim/AOT warnings in client packages. |
| K5 | **Source generator** like `Bit.BlazeDb.Generators`: `TreatAsLocalProperty="TargetFrameworks"`, `IsRoslynComponent`, `IsPackable=false`, `IsAotCompatible=false`, `Microsoft.CodeAnalysis.CSharp` 4.8.0 (Bsync uses 4.14.0: check which newer APIs it relies on), `AnalyzerReleases.Shipped.md` / `Unshipped.md` listing `BSYNC001...`. Keep packing it into `Bit.Bsync` under `analyzers/dotnet/cs`. | The packed `Bit.Bsync` contains the analyzer; a consumer project gets the generated code. |
| K6 | **TypeScript for the browser scripts.** The five hand-written modules in `Bsync.Blazor/wwwroot` (73.6 KB: `bsync-indexeddb.js`, `bsync-blobs.js`, `bsync-blob-encryption.js`, `bsync-cache-locks.js`, `bsync-orchestration.js`) become `Scripts/*.ts` with `package.json`, `package-lock.json` and `tsconfig.json`, built by tsc and minified by esbuild in Release through the MSBuild targets copied from `Bit.Bsqlite.csproj`. The output names follow the pattern `wwwroot/bit-bsync-*.js`, and the root `.gitignore` gets the generated paths. The file names are not persisted (only N6 strings are). | A Release pack contains minified `bit-bsync-*.js`; browser tests pass. |
| K7 | **`Bit.Bsync.Maui` with platform frameworks by default.** Today `Bsync.Maui` builds only `net10.0` unless `-p:BsyncMauiPlatforms=true`, so the packed package has none of the `#if ANDROID` / `#if IOS || MACCATALYST` code (WorkManager, BGTaskScheduler, background URLSession). Follow `Bit.BbScanner.Maui`: `net11.0-android;...;net10.0-maccatalyst`, `UseMaui`, platform version floors, and its dedicated workload-restore and build steps in the NuGet workflows (packed on Windows). | The packed package has the android, ios and maccatalyst folders. |
| K8 | **No native SQLite in the library and nothing native in browser builds.** `Bsync.Storage.Sqlite` already leaves the bundle to the app, but its samples and tests pin `SQLitePCLRaw.bundle_e_sqlite3` 2.1.12. Under net11/EF Core 11 the ecosystem is on SQLitePCLRaw 3.x, and Boilerplate already hit NU1107 restore failures of this kind. Use per-framework ranges for anything SQLitePCLRaw-related, and add a `buildTransitive/Bit.Bsync.Storage.Sqlite.targets` that keeps native SQLite out of `browser-wasm` builds (pattern: `Bit.Bsqlite/buildTransitive/Bit.Bsqlite.targets`). A shared client project such as Boilerplate's `Client.Core` serves both WebAssembly and MAUI. Document how to use SQLCipher next to EF Core Sqlite, whose `bundle_e_sqlite3` it cannot coexist with. | A WebAssembly app that references `Bit.Bsync.Storage.Sqlite` transitively publishes without native SQLite; tests run on SQLitePCLRaw 2.x (net10) and 3.x (net11). |
| K9 | **Package set and descriptions.** Final list: `Bit.Bsync`, `Bit.Bsync.Testing`, `Bit.Bsync.Attachments`, `Bit.Bsync.Offline`, `Bit.Bsync.Blazor`, `Bit.Bsync.Storage.Sqlite`, `Bit.Bsync.Maui`, `Bit.Bsync.Server.AspNetCore`, `Bit.Bsync.Server.EntityFrameworkCore`, `Bit.Bsync.Server.PostgreSql`, `Bit.Bsync.Server.SqlServer`, plus any package that section 8 adds (O1, O8). Remove plan-internal references from descriptions ("(D1)", "ADR-014", "docs/protocol.md section 8"). | `dotnet pack` of the slnx produces exactly these packages. |

---

## 6. Phase D: tests, tools and CI

| Id | Work | Evidence today | Done when |
|---|---|---|---|
| T1 | **Migrate xunit 2.9.2 (VSTest) to MSTest on Microsoft.Testing.Platform.** bitplatform's `src/global.json` sets the MTP runner, which does not run VSTest projects. Mechanical mapping: `[Fact]`→`[TestMethod]`, `[Theory]`+`[InlineData]` (209)→`[DataRow]`, `[MemberData]` (81)→`[DynamicData]`, `Assert.Throws*` (334), `IAsyncLifetime` (35)→`[TestInitialize]`/`[TestCleanup]` async, `ITestOutputHelper` (7)→`TestContext`, collection fixtures (`CollectionDefinition` 5, `ICollectionFixture` 1, `IClassFixture` 2)→`[ClassInitialize]`/`[AssemblyInitialize]` plus `[DoNotParallelize]` where xunit collections serialized tests, `Skip =` (15)→`[Ignore]` or `Assert.Inconclusive` with the same conditions. Do it in bitlabs, before the renames. | Test counts per project equal the A2 baseline; `dotnet test` passes on Windows, Linux and macOS in `bsync.yml`. |
| T2 | **Test project names and layout**: `Tests/Bit.Bsync.Tests`, `Tests/Bit.Bsync.Tests.E2E` (today's `Bsync.Tests.Browser` + `BrowserHost`), `Tests/Bit.Bsync.Tests.PostgreSql`, `Tests/Bit.Bsync.Tests.SqlServer`, `Tests/Bit.Bsync.Tests.SqliteEncrypted` (+ crash hosts), `Tests/Bit.Bsync.Tests.Mcp` (new, L3), `Tests/Bit.Bsync.Benchmarks`. Target `net11.0;net10.0` like other utilities' unit tests. | Each runs with `cd <test dir> && dotnet test` from `src`. |
| T3 | **Split CI by bitplatform's rule** (`src/CLAUDE.md`). `ci.bsync.yml` (`pull_request` on `src/Utilities/Bsync/**`, `workflow_dispatch`, `workflow_call`; ubuntu): build the slnx, run unit tests (including encrypted SQLite and the in-process crash tests if they need no external service), and pack every package the way `cd.nuget.packages.yml` will. `ci.bsync.e2e.yml` (`workflow_dispatch`, `workflow_call` only): Playwright browser suites against the published demo or sample (`chromium`, `firefox`, `webkit`), the WPF/Hybrid suite on Windows, the database suites (Q6) and the package consumers (T7). | Both workflows are green; the main workflow has no browser or database dependency. |
| T4 | **Database and object-store suites.** They read `BSYNC_POSTGRES`, `BSYNC_SQLSERVER`, `BSYNC_PG_BIN`, `BSYNC_CAPTURE_TEST_CONNECTION` and `BSYNC_OBJECTSTORE_*`. With Q6 accepted, run them with `postgres:17`, `mcr.microsoft.com/mssql/server:2022-latest` and an S3-compatible service container in the E2E workflow. Either way, each suite skips cleanly with a clear message when its variable is unset, and its README states how to run it locally. | The E2E workflow runs them, or the README documents the local run and the skip is visible in the test output. |
| T5 | **Python and Node tooling.** No bitplatform workflow runs Python. `scripts/release.py`, `test_release.py`, `verify_symbols_test.py`, `check_http_compatibility.py`, `check_capabilities_migration.py`, `check_native_bindings.py`, `baselines/published-0.5.0-packages.json` and `src/Tools/Bsync.PackageVerifier` exist for bitlabs' own release process and are replaced by bitplatform's release workflows: drop them. Port the checks that test product behavior (HTTP compatibility with older packages, capabilities migration) to C# tests in the E2E suite. `generate_chunked_vector.mjs` and `test_browser_lock_release.mjs` become part of a `Tests/bit-bsync-js` npm test folder (precedent: Bsqlite, Belemetry) or C# tests. | No `.py` file remains; every ported check has a test. |
| T6 | **Old-version fixtures** (`Bsync.Fixtures.V010`, `V020`, `V040`, `Browser.V020`, `Http`) reference published `Bsync` 0.x packages and prove that data written by old versions still reads (Q4). Keep them under `Tests/Fixtures/`, out of the main solution build if they slow it, and run them from the E2E workflow. Add a fixture captured from published 0.5.0 (the plan's R3) and one from the last bitlabs 0.6.0 build before the move. | The compatibility tests run against all fixtures in CI. |
| T7 | **Package consumers** (`src/Tests/PackageConsumers`: Tests, Web, Browser, Migration, Workflows). Retarget `nuget.config` from the patterns `Bsync`/`Bsync.*` to `Bit.Bsync*`, take the version from `ReleaseVersion`, and run them in the E2E workflow after a pack. Closest precedent: `ci.templates.e2e.yml`. | The consumers build only against packed packages. |
| T8 | **`src/Tools`.** bitplatform utilities have no `Tools` folder. `Bsync.ChunkBenchmark` joins `Tests/Bit.Bsync.Benchmarks`. `Bsync.BrowserQualification`, `Bsync.ObjectStoreQualification` and `Bsync.FixtureCapture` become E2E tests or documented manual tools under `Tests/`. `Bsync.BrowserStorageEvaluation` (an evaluation record, E2 in the implementation plan) is summarized in `docs/engineering` and dropped. `Bsync.PackageVerifier` is dropped (T5). | Nothing remains under `src/Tools`. |
| T9 | **Map the nine bitlabs workflows.** `bsync.yml`→T3. `bsync-nightly.yml`, `bsync-browser-chunks.yml`, `bsync-chunk-memory.yml`, `bsync-chunk-native-aot.yml`, `bsync-native-background.yml`, `bsync-object-store.yml` and `bsync-object-store-local.yml` become `workflow_dispatch` jobs of `ci.bsync.e2e.yml`, or are dropped where only a release gate used them. `bsync-release.yml` is dropped (bitplatform releases all packages together). Multi-OS unit runs: bitplatform's main CI is ubuntu-only; keep Windows and macOS runs in the E2E workflow, because the SQLite store and the file locks behave differently there. | Every bitlabs job has a destination or a recorded reason for dropping it. |

---

## 7. Phase E: layout, demo, samples, MCP server and docs

| Id | Work | Done when |
|---|---|---|
| L1 | **Target layout** of `src/Utilities/Bsync`: `README.md`, `PackageIcon.png`, `Bit.Bsync.slnx` (with the standard `/.Solution Items/`: `../../../.gitignore`, `../../.editorconfig`, `../../Bit.Build.props`, `../../global.json`, `README.md`), the package folders `Bit.Bsync*/`, `Demo/Client`, `Demo/Server`, `Samples/*`, `Tests/*`, `docs/`, optional `CLAUDE.md`. Not included: LICENSE, CHANGELOG, `.editorconfig`, `.gitignore`, `Directory.*.props`, `global.json`. | The tree matches. |
| L2 | **Demo website** `Demo/Client` (`Microsoft.NET.Sdk.BlazorWebAssembly`) and `Demo/Server` (`Microsoft.NET.Sdk.Web`), built from `Samples/Bsync.Demo` with the shared site chrome copied from another demo (`Layout/{Header,Footer,CommandPalette,DocsLayout,DocsPager,MainLayout}`, `DocsCatalog.cs`), the telemetry targets and `SiteTelemetryScript`. The server needs a durable authority: decide between a SQL Server or PostgreSQL database on the demo host and the in-memory authority with a reset notice. Leave `Bit.Minifier` out if the client runs EF Core. | `https://bsync.bitplatform.dev` serves the demo. |
| L3 | **MCP server** on the demo server at `/mcp` (`ModelContextProtocol.AspNetCore`), with `McpController`, `McpPrompts`, `McpResources` and the `Bsync{ApiCatalog,SearchIndex,ServerInstructions,SetupGuide,SourceCatalog,XmlDocs}` services, linking `src/Utilities/Shared/Mcp/McpSearch*.cs`, embedding the README, `docs/*.md` and the package READMEs. `Tests/Bit.Bsync.Tests.Mcp` boots the real `Program`. A `Pages/McpServer.razor` page describes it. | The MCP tests pass; the platform chatbot can query it (M3). |
| L4 | **Samples** in bitplatform's shape: `Samples/Core` (Razor class library), `Auto`, `Server`, `Wasm`, `Maui`, plus `Wpf` (precedent: Belemetry's `WinForms`) and `Lazy` if lazy loading on WebAssembly is supported (then also `LazyLoadingTests` and an entry in `src/Utilities/Shared/LazyLoading.md`). Map the existing samples: Notes.Client/Server→`Wasm`/`Server`, WebApp→`Auto`, Hybrid.Maui→`Maui`, Hybrid.Wpf→`Wpf`, Tasks.* (EF Core on SQL Server; used by the SQL Server tests)→`Samples/Tasks`, Background.Android/Apple and NativeBackground→folded into `Maui`, Shared→`Core`. | Every sample builds in `Bit.Bsync.slnx` and in the release-build matrix. |
| L5 | **README in the bitplatform shape**: pitch and code sample, Contents, Why, Packages, Install, setup per host, Hosting models, Lazy loading on WebAssembly, Trimming and AOT, Upgrading (from `Bsync` 0.x to `Bit.Bsync`, built from the CHANGELOG), MCP server, Tests (commands), Documentation, License (MIT, root LICENSE). Drop the "Status" section that speaks of "this branch", 0.6.0 and release qualification. Absolute links to `https://github.com/bitfoundation/bitplatform/blob/develop/src/Utilities/Bsync/...`. | No relative link leaves the folder (today: `../.github/workflows/bsync.yml`). |
| L6 | **Docs.** `getting-started.md`, `concepts.md`, `guide.md` and `protocol.md` stay as user guides (embedded by the MCP server) and are updated for the new names, packages and registration methods. `architecture.md`, `implementation-plan.md` and this file move to `docs/engineering/`. The support matrix and the CI references point at bitplatform workflows. | `grep -rn "Bsync\.\(Client\|Blobs\|Server\|Storage\)" docs` finds no stale namespace; every `using` in docs is `using Bit.Bsync;`. |
| L7 | **CHANGELOG.** bitplatform has no changelog files; release notes are GitHub releases. Fold the 0.x history into the README "Upgrading" section and keep the full file in `docs/engineering/history.md` for reference. | No `CHANGELOG.md` in the bitplatform folder. |

---

## 8. Phase F: library work for Boilerplate's offline feature

What Boilerplate needs today and plans to need: Datasync push/pull of user-owned `TodoItem`s; a client EF Core
database on Bit.Bsqlite; per-tenant data (`ITenantAware`, the `t-id` claim) in most other entities; Guid v7 keys and a
`long Version` concurrency column; EF Core migrations as the only source of server schema on Sqlite (default),
SqlServer, PostgreSQL and MySql; one source-generated `AppJsonContext`; an `HttpClient` handler chain for auth refresh,
retry and the online flag; Bswup `FullOffline` PWAs; and offline sales, stock, field-service and form-with-photo
scenarios on the roadmap. The template changes come later. These items make the library ready for them, and the
API-shaping ones (marked **API**) land before the first `Bit.Bsync` prerelease (principle 3).

| Id | Work | Why | Done when |
|---|---|---|---|
| O1 | **API.** An **EF Core authority** (`Bit.Bsync.Server.EntityFrameworkCore`) whose feed, receipts and access tables are EF entities on the application's own `DbContext`, so it runs on any relational EF provider. Keep the PostgreSQL and SQL Server authorities as the optimized paths. Or, if Q8 is answered the other way, document the restriction prominently. | Bsync's durable authorities cover only PostgreSQL and SQL Server; Boilerplate's default server database is Sqlite and it also offers MySql. | The authority conformance suite (`Bit.Bsync.Testing`) passes on EF Core Sqlite, SQL Server and PostgreSQL. |
| O2 | **API.** **Schema through EF migrations.** A `ModelBuilder` extension that adds Bsync's server tables to the application's model, and an option on every authority to skip its own DDL bootstrap (today `PostgreSqlSchema`/`SqlServerSchema` create `bs_*` tables and the `bsync` schema themselves, with no switch). | Boilerplate creates and upgrades schema only through `MigrateAsync`; its DevMcp schema tools read `__EFMigrationsHistory`. | `dotnet ef migrations add` on a sample `DbContext` produces the Bsync tables, and the authority starts against them without creating anything. |
| O3 | **API.** **Publish on plain `SaveChangesAsync`.** A `SaveChangesInterceptor` that publishes changes to mapped entity sets automatically, next to the existing `SaveChangesAndPublishAsync`. Until then, document that every server-side write must go through the publisher; promote change capture (implementation plan C9) separately. | Boilerplate's controllers call plain `SaveChangesAsync`; their changes would never reach replicas. | A test writes through an ordinary `DbContext` and a replica pulls the change. |
| O4 | **API.** **Guid keys.** Define one canonical string form for Guid ids and make `SyncEntitySet` use it in both directions (today it writes `guid.ToString("N")`, while .NET and Boilerplate default to the dashed `"D"` form), or make the format configurable. Provide a helper for time-ordered ids (`Guid.CreateVersion7`). | Boilerplate entities use Guid v7 keys; a format mismatch makes the same row two documents. | Round-trip tests for `Guid` keys in both formats. |
| O5 | **API.** **Coexistence with the application's own concurrency and audit columns.** `SyncEntitySet` maps members by name; let it ignore configured members (`Version` as rowversion/`xmin`, app-stamped `UpdatedAt`/`CreatedAt`, `TenantId`) and keep the document's `UpdatedAt` (HLC) separate from an entity's `UpdatedAt` of another type. | Boilerplate's `AppDbContext` stamps `Version` and timestamps itself and excludes Datasync entities by type today. | A sample entity with `long Version` and its own `UpdatedAt` syncs without either side overwriting the other. |
| O6 | **API.** **JSON from the application's options.** Add `AddCollection` overloads that take an `IJsonTypeInfoResolver` or `JsonSerializerOptions` (a resolver chain), in addition to `JsonSerializerContext`, and document that protocol envelopes keep Bsync's own context. | Boilerplate chains `AppJsonContext` and `IdentityJsonContext` into one `JsonSerializerOptions` singleton; Bsync accepts only a `JsonSerializerContext` today (`BsyncClientBuilder.AddCollection`, `BsyncServerBuilder.AddCollection`). | A sample registers collections from a resolver chain, trimmed, with `JsonSerializerIsReflectionEnabledByDefault=false`. |
| O7 | **API.** **User-scoped and tenant-scoped collections in one app.** `MapBsync` takes one `resolveScope` for all collections. Support a scope resolver per collection or per collection group (`MapSyncCollections` / `SyncCollectionGroupBuilder` may already allow it: verify), and make sure the EF write handler runs with the request's tenant so global query filters (`HasQueryFilter(x => x.TenantId == ...)`) and tenant stamping apply. | `TodoItem` is per user; most other Boilerplate entities are per tenant. Skipping the filter would leak data across tenants. | A test maps one user-scoped and one tenant-scoped collection; a cross-tenant read and write are refused. |
| O8 | **API.** **A local store over Bit.Bsqlite** (`Bit.Bsync.Storage.Bsqlite` or inside `Bit.Bsync.Storage.Sqlite`) implementing the client storage contract on Bsqlite's OPFS/IndexedDB/in-memory providers in the browser and its native SQLite in Hybrid. It must pass the store conformance suite and the crash tests. | Boilerplate already ships Bsqlite; a second local database (Bsync's IndexedDB) adds download size and a second wipe path. | The store conformance suite passes on Bsqlite in Chromium, Firefox and WebKit and on native SQLite. |
| O9 | **HTTP integration recipe and tests.** `UseHttp(server, sp => HttpClient)` already accepts the application's `HttpClient`, and `MapBsync` returns a `RouteGroupBuilder`. Add tests and a recipe for: a versioned prefix (`api/v1/sync`), authorization policies on the group, the cookie-mode custom-header requirement next to the app's CSRF filter, a standalone API host (CORS), and the client's auth-refresh/retry handler chain (a 401 refresh followed by a successful push). | These are Boilerplate's actual hosting constraints. | The tests exist and pass. |
| O10 | **Account lifecycle recipe.** Bsync partitions replicas per account and can wipe them. Write the sign-in/sign-out recipe (open the account's replica, lock or wipe on sign-out, push first when possible), and cover a device shared by two users. | Boilerplate keeps one shared offline database per device and never wipes it on sign-out. | A test signs out user A, signs in user B on the same device, and B never sees A's data. |
| O11 | **Last-writer-wins in one line.** `LastWriteWinsConflictHandler<T>` and `ClientWinsConflictHandler` exist; make them selectable with one builder call, and document the difference from Datasync's `ClientWinsConflictResolver`. | Boilerplate has no conflict UI and expects last-writer-wins. | The README shows the one-liner. |
| O12 | **Blazor Server and prerendering.** Verify that `ServerSyncCollection` gives each circuit only its own user's data, and document it as the replacement for Boilerplate's single server-side `App_Data/AppOffline.db` shared by every circuit. | That shared file mixes users' data today. | A two-user Blazor Server test. |
| O13 | **Size and trimming budget.** Measure the bytes Bsync adds to a published, trimmed WebAssembly app (with and without O8), with `WasmStripILAfterAOT` and with AOT. Record the numbers in the README; add a publish-gate E2E that fails when they grow. | Boilerplate's TodoOffline budget is 9.9 MB, and its AOT path must stay working. | Numbers recorded; the gate runs in `ci.bsync.e2e.yml`. |
| O14 | **PWA (Bswup).** Bsync registers no service worker. Document that `FullOffline` must cache `_content/Bit.Bsync.Blazor/bit-bsync-*.js`, and that any future background-sync piece loads inside Bswup's worker through `importScripts`, never as a second worker. | Bswup owns the service worker in Boilerplate. | Doc section present; the offline E2E runs with the service worker installed. |
| O15 | **Attachments on the app's blob storage.** Bsync's server blob stores are a file store and an S3 recipe in the samples. Define the server blob-store contract so an adapter over FluentStorage (Local, S3, Azure Blob) is a few lines, and ship the adapter or a sample. | Boilerplate stores profile, product and chat images through FluentStorage; offline forms with photos and signatures are on its roadmap. | A sample syncs an attachment through a FluentStorage-backed store. |
| O16 | **Migration guide from CommunityToolkit.Datasync.** Map `TableController`/`IRepository` to collections and write handlers, `OfflineDbContext`/`PushAsync`/`PullAsync` to `ISyncCollection` and the session, `ITableData` to `ISyncEntity`, and say what happens to data already in a Datasync offline database (migrate or wipe). Include the client-side replacements for `bit migration --offline` and the DevTools "clear app files" deletion. | The template switch will be written from this guide. | `docs/migrating-from-datasync.md` exists and is embedded in the MCP server. |
| O17 | **Native background sync (optional).** Package K7 and a recipe for wiring WorkManager/BGTaskScheduler into a MAUI app that already has its own startup. | Boilerplate has no background sync today; it is not needed for the first switch. | Recipe in the guide. |

---

## 9. Phase G: open release gates carried over

These come from the [implementation plan](implementation-plan.md). They do not block the move, but they block calling
Bsync production-ready, and so they block making it the default in Boilerplate. Boilerplate's marketing promises
offline sync on all five platforms.

| Id | Gate |
|---|---|
| G1 (R1) | CI reliably green in bitplatform: ten consecutive E2E runs on Windows, Linux and macOS. |
| G2 (E6, R7, B10) | Device qualification: SQLite/SQLCipher and the MAUI sample on Android, iOS and Mac Catalyst; native Safari and mobile browsers; errno 35 file-lock behavior on Apple platforms. |
| G3 (R5) | Independent cryptography review of the blob envelopes and IndexedDB record encryption. |
| G4 (C4) | Cross-collection consistency, so parents and children (an order and its lines, a product and its stock) commit and arrive together. Boilerplate's planned offline sales and stock scenarios need it. |
| G5 (R3) | Old-client/new-server and new-client/old-server fixtures, now including the last bitlabs build (T6). |
| G6 (R8, R9) | Declared and measured performance and storage budgets; API baselines, docs and support matrix agree for each release. |

---

## 10. Phase H: the move and its registrations in bitplatform

Branch from `develop` and commit as `feat(bsync): add new Bsync project #<issue>`. The repository-level
registrations below come from the commits that added Bsqlite, BlazeDb, Belemetry, Bcrdt and Blex, and from the
removal of Bortable (`4353ab8ab3`).

| Id | Work |
|---|---|
| M1 | Copy the prepared folder to `src/Utilities/Bsync` and compare `git ls-files` of both sides (bitlabs rule 7) so nothing is lost. |
| M2 | Workflows: `ci.bsync.yml` and `ci.bsync.e2e.yml` added to `all.utilities.ci.yml` and `all.utilities.e2e.ci.yml`; `cd.bsync.demo.yml` (publish on ubuntu, deploy with `./.github/actions/deploy-to-server`, IIS site `C:\inetpub\BsyncDemo`, app pool `Bsync`, `https://bsync.bitplatform.dev`) added to `all.apps.cd.yml`; a row in `all.release.build.yml`; build and pack steps for every package (K9) in the `pack-utilities` job of `cd.nuget.packages.yml` and `cd.prerelease.nuget.packages.yml`, with the MAUI package handled like `Bit.BbScanner.Maui`, and `src/Utilities/Bsync/**` in the `push.paths` of `cd.nuget.packages.yml`. Keep `.github/workflows/README.md` accurate. |
| M3 | Lists: `src/Bit.slnx` (a `/Utilities/Bsync/` folder with the packages, `/Demo/`, `/Samples/<X>/`, `/Tests/`); the utilities table in the root `README.md`; `ProductCatalog.cs` and `Urls.cs` in `src/Websites/Platform/src/Bit.Websites.Platform.Client/Shared`; `librariesWithMcpServers` in the Platform server's `SignalR/AppHub.cs`; the product list in `src/BlazorUI/Demo/Bit.BlazorUI.Demo.Server/SignalR/AppHub.cs` and `src/BlazorUI/CLAUDE.md`; the library lists in `.github/copilot-instructions.md` and `src/Utilities/CLAUDE.md`. |
| M4 | Agents and ignores: `.github/agents/version-bump/locations.json` (and `rules.json` plus a `ReleaseVersionLiteral` for any hand-written version string); the `Microsoft.CodeAnalysis.CSharp` 4.8.0 pin row and EF Core notes in `.github/agents/dependency-update.md`; the generated `Scripts`/`wwwroot` JavaScript paths in the root `.gitignore`. |
| M5 | Operations outside the repository: the IIS site, app pool, DNS and Cloudflare entry for `bsync.bitplatform.dev`; a database for the demo if L2 chooses one; NuGet deprecation of `Bsync.*` (Q10) after the first prerelease. |

---

## 11. Phase I: retire Bsync in bitlabs

| Id | Work |
|---|---|
| X1 | Replace `Bsync/` with a short README that points to `src/Utilities/Bsync` in bitplatform, or remove the folder entirely, as the bitlabs maintainers prefer. |
| X2 | Remove the nine `bsync*.yml` workflows and the Bsync row and section of the bitlabs root `README.md`. |

---

## 12. Order of work

1. Section 2 decisions.
2. Phase A (A1-A4) in bitlabs.
3. T1 (MSTest) in bitlabs, so the test suite is stable before the renames.
4. Phase B (N1-N9) in bitlabs, one PR per package where possible, with A3 and the API baseline diff reviewed each
   time.
5. K1, K5, K6, K7, K8 and N8 in bitlabs (multi-targeting, generator, TypeScript, MAUI frameworks, SQLite packaging,
   Testing package).
6. The **API** items of section 8 (O1-O8), in bitlabs or right after the move but before the first `Bit.Bsync`
   prerelease.
7. Phase H (move and registrations) together with K2-K4 and N10, which need bitplatform's build files and keys, and
   Phase E (L1-L7).
8. Remaining section 8 items and section 9 gates in bitplatform.
9. Phase I.

---

## 13. Final verification before the first `Bit.Bsync` prerelease

Run each check in bitplatform on the final branch.

- [ ] `grep -rhoE '^namespace [A-Za-z0-9_.]+' --include=*.cs src/Utilities/Bsync/Bit.Bsync*` prints only `namespace Bit.Bsync`
      (plus the polyfill).
- [ ] The prefix script finds no type outside `Bsync*`/`IBsync*`/`BitBsync*`; the one-type-per-file script finds no
      file with two top-level types; no two types share a name (N2-N4).
- [ ] Every package `.csproj` has `RootNamespace Bit.Bsync`, imports `Bit.Build.props`, targets `net11.0;net10.0`
      (or platform frameworks for MAUI, `netstandard2.0` for the generator) and pins nothing exactly.
- [ ] The frozen-identifier test (A3) passes, and the compatibility fixtures (T6) read data written by 0.4, 0.5 and
      the last bitlabs build.
- [ ] Test counts match the A2 baseline plus any new tests; no test was dropped by the MSTest migration.
- [ ] `dotnet build -c Release` with `CI=true` has no trim/AOT warnings in client packages and no CS8002.
- [ ] `dotnet pack` produces exactly the K9 packages; `Bit.Bsync` contains `analyzers/dotnet/cs/Bit.Bsync.Generators.dll`;
      `Bit.Bsync.Maui` contains its android, ios and maccatalyst assemblies; `Bit.Bsync.Blazor` contains the minified
      `bit-bsync-*.js`; every package shows `bit platform` and the `ReleaseVersion`.
- [ ] A trimmed WebAssembly app that references `Bit.Bsync.Storage.Sqlite` transitively publishes without native
      SQLite (K8); the size budget (O13) is recorded.
- [ ] The package consumers (T7) pass against packed packages only.
- [ ] `grep -rn "msynk\|bitlabs\|_content/Bsync\.Blazor\|using Bsync" src/Utilities/Bsync` is empty, and every docs
      link resolves.
- [ ] `ci.bsync.yml` and `ci.bsync.e2e.yml` are green and registered in the All workflows; the demo and its MCP
      server respond at `https://bsync.bitplatform.dev` and `/mcp`.
- [ ] Every registration in M2-M4 is present.
- [ ] The API items O1-O8 are merged and documented, and `docs/migrating-from-datasync.md` (O16) exists.

---

## Appendix: baseline numbers (A2)

Recorded 2026-12-06 on Windows 11 with the .NET 11.0.100 SDK, from bitlabs `23f5f66` (xunit) and after T1 (MSTest).

| Measure | xunit (`23f5f66`) | After T1 (MSTest) |
|---|---|---|
| `Bsync.Tests`: test cases run | 1,092 passed | 1,133 passed (1,092 + 41 frozen-identifier rows) |
| `Bsync.Tests.SqliteEncrypted`: test cases run | 39 passed | 39 passed |
| `Bsync.Tests.PostgreSql`: tests discovered | 79 | 79 (same names) |
| `Bsync.Tests.SqlServer`: tests discovered | 157 | 157 (same names) |
| `Bsync.Tests.Browser`: tests discovered | 189 | 199 (same tests; MSTest lists five browser theories per data row where xunit listed them once) |
| `[Fact]`/`[Theory]` methods (all test projects) | 826 (Bsync.Tests 624, SqlServer 95, Browser 62, PostgreSql 31, SqliteEncrypted 9, PackageConsumers 5) | |
| Public API baseline lines (`src/Tests/api`) | 3,344 | unchanged |
| Top-level types in packages / public / already prefixed | about 489 / about 423 / 14 | |
| Package `.cs` files / files with more than one top-level type | 284 / 72 | |

A green hosted `bsync.yml` run could not be looked up from this machine (no GitHub CLI login); record its run id here
before Phase B starts.
