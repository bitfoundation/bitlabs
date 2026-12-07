# Internals shared between Bsync packages

Port plan item N9. Every `InternalsVisibleTo` between two shipped packages is listed here with what it is used for.
Entries were checked one by one on 2026-12-07: each listed entry is required (the consumer does not compile without it);
the entries that were not required were removed.

## Why these stay internal

The shared members are engine plumbing, not API: deadline accounting, failure classification, rule evaluation, metric
instruments and storage helpers. Making them public would freeze them under the compatibility policy without giving
applications anything they should call. All Bsync packages ship together at one version (bitplatform's single
`ReleaseVersion`), so a consumer never pairs a package with internals from another release. bitplatform uses the same
pattern between the packages of one library (for example `Bit.Bcrdt` and `Bit.Bcrdt.Server`).

In bitplatform every assembly is strong-named, so each entry needs the `PublicKey` attribute with both keys, as in
`src/Utilities/Bcrdt/Bit.Bcrdt/Bit.Bcrdt.csproj` (plan item K3).

## Package to package

| Provider | Consumer | Errors without it | What the consumer uses |
|---|---|---|---|
| `Bsync` | `Bsync.Attachments` | 82 | `BsyncCooperativeDeadline` (`Token`, `Remaining`, `Expired`), the `BsyncDiagnostics.Meter` instrument factory |
| `Bsync` | `Bsync.Offline` | 50 | `BsyncCooperativeDeadline`, `BsyncDiagnostics`, `BsyncOfflineDiagnosticJson` |
| `Bsync` | `Bsync.Blazor` | 11 | `BsyncQueries`, `BsyncQuery<TDocument>` internals, `BsyncRecordUpdate<TDocument>`, `BsyncUnsubscriber` |
| `Bsync` | `Bsync.Storage.Sqlite` | 5 | `BsyncRecordUpdate<TDocument>` |
| `Bsync` | `Bsync.Server.SqlServer` | 21 | `BsyncOperationFailures`, `BsyncRules<TDocument>` checks (`CheckWrite`, `ResolvePull`, `AcceptsHidden`), `BsyncAuthorityMetrics`, `BsyncReaderChanges` |
| `Bsync` | `Bsync.Server.PostgreSql` | 22 | the same authority helpers as SQL Server |
| `Bsync` | `Bsync.Server.EntityFrameworkCore` | 23 | the same authority helpers as SQL Server (`BsyncOperationFailures`, `BsyncRules<TDocument>.CheckWrite`/`ResolvePull`, `BsyncPushRequest<TDocument>.AcceptsHidden`, `BsyncCallContext.Bucket`, `BsyncAuthorityMetrics`, `BsyncReaderChanges`) for the EF Core authority |
| `Bsync.Attachments` | `Bsync.Offline` | 10 | `BsyncAccountWorkScope`, `BsyncBlobTransferManager` and `BsyncChunkedEncryptedBlobCache` internals, `BsyncMaintenanceOwnerSupport`, `BsyncPackageOwnerManifests`, `BsyncStreamingSha256` |
| `Bsync.Attachments` | `Bsync.Blazor` | 2 | `IBsyncImportStagingCollector`, `IBsyncPlainBlobCache` |

Removed as unused: `Bsync.Attachments` to `Bsync.Storage.Sqlite`, `Bsync.Server.SqlServer` and `Bsync.Server.PostgreSql`;
`Bsync.Offline` to `Bsync.Blazor` and `Bsync.Storage.Sqlite`.

## Package to test project

`Bsync`, `Bsync.Attachments`, `Bsync.Offline`, `Bsync.Blazor`, `Bsync.Server.AspNetCore` and
`Bsync.Server.EntityFrameworkCore` expose internals to `Bsync.Tests`; `Bsync.Blazor` also to `Bsync.Tests.BrowserHost`;
`Bsync.Storage.Sqlite` to `Bsync.Tests.SqliteEncrypted` and its crash host.

`Bsync.Testing` needs no internals: it is built only on the public API, as a third-party authority's tests would be.
