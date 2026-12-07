# Getting started

Each host needs about twenty lines: a document type with a source-generated JSON context, one `AddBitBsyncServices` call in the
client and one `AddBitBsyncServerServices` plus `MapBitBsync` in the server (D2, D3). The sections after the quick starts show the
same pieces without the builders, for custom hosts and tests.

## The document and its JSON

```csharp
public sealed class Note : IBsyncEntity
{
    public string Id { get; set; } = Guid.CreateVersion7().ToString();
    public BsyncHlcTimestamp UpdatedAt { get; set; }
    public bool Deleted { get; set; }

    public string Title { get; set; } = string.Empty;
}

// The document and the four protocol messages, source-generated (trim and AOT safe).
[JsonSerializable(typeof(Note))]
[JsonSerializable(typeof(BsyncPullRequest))]
[JsonSerializable(typeof(BsyncPullResult<Note>))]
[JsonSerializable(typeof(BsyncPushRequest<Note>))]
[JsonSerializable(typeof(BsyncPushResult<Note>))]
public sealed partial class NotesJson : JsonSerializerContext;
```

### Or let the generator write the plumbing

The `Bsync` package includes a source generator (D4). Mark a `partial` class with `[BsyncDocument]`, derive it from
`BsyncEntity` (or declare `Id`, `UpdatedAt` and `Deleted` yourself), and keep the one JSON context above:

```csharp
[BsyncDocument("notes")]
public partial class Note : BsyncEntity
{
    [BsyncIndexed] public string Title { get; set; } = string.Empty;   // a local index: Note.SyncIndexes.Title
    [BsyncMergeAsSet] public List<string> Tags { get; set; } = [];      // merged as a set: Note.SyncMergeOptions
}
```

The generator adds `Note.SyncClone` (a copy without reflection or JSON), `Note.SyncIndexes.All`,
`Note.SyncMergeOptions` and the registrations `bsync.AddNote()` (client, with the context, indexes and cloner) and
`bsync.AddNote()` (server). It cannot write the JSON context: one generator's output is invisible to another, so
System.Text.Json's generator would not see it. It warns (`BSYNC001`) when no context serializes the class, and
explains why it skipped the cloner (`BSYNC003`) when a member has a type it does not know how to copy.

## Server (ASP.NET Core)

```csharp
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddBitBsyncServerServices(bsync => bsync
    .UsePostgreSql(NpgsqlDataSource.Create(builder.Configuration["Bsync:PostgreSql"]!))   // or .UseSqlServer(connectionString)
    .AddCollection<Note>("notes", NotesJson.Default));
builder.Services.AddAuthentication().AddJwtBearer();
builder.Services.AddAuthorization();

var app = builder.Build();
app.UseAuthentication();
app.UseAuthorization();
app.MapBitBsync(http => http.User.FindFirst("tenant")?.Value);   // the caller's scope; anonymous callers get 401
app.Run();
```

`AddCollection` takes the application hooks (`CanWrite`, `Validator`, `Readers`, `WriteHandler`, …) in its
`configure` callback. `UseInMemory()` keeps everything in memory for demos.

## Blazor WebAssembly

```csharp
builder.Services.AddBitBsyncServices(bsync => bsync
    .UseHttp(new Uri(builder.HostEnvironment.BaseAddress))
    .UseIndexedDb()
    .AddCollection<Note>("notes", NotesJson.Default));
```

Components inject `IBsyncCollection<Note>` to read and write and `BsyncSession<Note>` for the status. One tab replicates
for all tabs of the browser profile; the others follow and hand over when shown.

## .NET MAUI (Blazor Hybrid) and WPF, WinForms, Avalonia, console

```csharp
builder.Services.AddBitBsyncServices(bsync => bsync
    .UseHttp(new Uri("https://example.com/"), _ => authenticatedHttpClient)
    .UseSqlite(FileSystem.AppDataDirectory)          // WPF: Environment.GetFolderPath(SpecialFolder.LocalApplicationData)
    .UseAccount((services, _) => Task.FromResult(signedInUserId))
    .AddCollection<Note>("notes", NotesJson.Default));
```

Add `SQLitePCLRaw.bundle_e_sqlite3` (or `bundle_e_sqlcipher` for encrypted replicas) to the app. MAUI apps add the
lifecycle and background recipes from the [guide](guide.md#maui-and-native-background).

## Blazor Server and the Auto render mode

The server project registers a server-connected collection that reads and writes the authority as the signed-in user;
the WebAssembly project registers the local one with `AddBitBsyncServices` as above. Components are the same in every render
mode:

```csharp
builder.Services.AddBitBsyncServerServices(bsync => bsync.UsePostgreSql(dataSource).AddCollection<Note>("notes", NotesJson.Default));
builder.Services.AddServerSyncCollection<Note>(
    sp => sp.GetRequiredService<IBsyncAuthority<Note>>(),
    BsyncDocumentCloner.Json(NotesJson.Default.Note),
    user => user.FindFirst("tenant")?.Value);
```

## Next steps

- [Concepts](concepts.md): local writes, push, pull, conflicts, groups and what is guaranteed.
- [Guide](guide.md): attachments, recovery, observability, upgrades, benchmarks and the support matrix.
- [Protocol](protocol.md), [architecture](architecture.md) and the [implementation plan](implementation-plan.md).

The rest of this page shows the same pieces one by one.

## Without dependency injection

```csharp
using Bit.Bsync;
using Bit.Bsync;
using Bit.Bsync;
using Bit.Bsync;
using Bit.Bsync;
// 1. A clock with a stable, persisted, per-replica node id ([A-Za-z0-9._~-], up to 64 chars).
var clock = new BsyncHybridLogicalClock(node: "device-a");

// 2. Local store + a transport to the server (in-memory reference implementations).
var store = new BsyncInMemoryLocalStore<Note>();
var server = new BsyncInMemorySyncServer<Note>();
var transport = new BsyncInProcessTransport<Note>(server);

// 3. The engine.
var engine = new BsyncEngine<Note>(store, transport, clock,
    conflictHandler: new BsyncLastWriteWinsConflictHandler<Note>());

// 4. Local-first writes (committed locally, queued for upload).
BsyncLocalWriteReceipt receipt = await engine.WriteAsync(new Note { Title = "Hello", Body = "world" });

// 5. Sync when connectivity allows, and check whether everything was done.
BsyncResult result = await engine.SyncAsync();
if (!result.IsComplete) { /* work remains: deferred, rejected or over budget */ }

// 6. Read what the app sees.
IReadOnlyList<Note> notes = await engine.QueryAsync();
```

```csharp
public sealed class Note : IBsyncEntity
{
    public string Id { get; set; } = Guid.CreateVersion7().ToString();
    public BsyncHlcTimestamp UpdatedAt { get; set; }
    public bool Deleted { get; set; }

    public string Title { get; set; } = string.Empty;
    public string Body { get; set; } = string.Empty;
}
```

## Trimming and AOT (Blazor WebAssembly)

The library is marked `IsAotCompatible`. Constructors that fall back to reflection-based JSON
(`BsyncEngine` without a cloner, `new BsyncInMemoryLocalStore<T>()`, `new BsyncInMemorySyncServer<T>()`) are annotated
with `[RequiresUnreferencedCode]`, so the trimming analyzer flags them. In trimmed or AOT builds use the
overloads that take delegates, for example with source-generated JSON:

```csharp
[JsonSerializable(typeof(Note))]
partial class AppJsonContext : JsonSerializerContext;

var clone = BsyncDocumentCloner.Json(AppJsonContext.Default.Note);   // or a hand-written n => n.Clone()
var store = new BsyncInMemoryLocalStore<Note>(clone);
var engine = new BsyncEngine<Note>(store, transport, clock, clone);

var server = new BsyncInMemorySyncServer<Note>(new BsyncInMemorySyncServerOptions<Note>
{
    Cloner = clone,
    Fingerprint = BsyncDocumentCloner.JsonFingerprint(AppJsonContext.Default.Note),
});
```

## Durable storage on native hosts (SQLite)

`Bsync.Storage.Sqlite` does not bring a native SQLite library, so plain and encrypted replicas share one package.
Add `SQLitePCLRaw.bundle_e_sqlite3` to the application (apps that use EF Core SQLite or `Microsoft.Data.Sqlite`
already have it), or `SQLitePCLRaw.bundle_e_sqlcipher` for [encryption at rest](#encryption-at-rest); never both.
Without either, opening a store throws an `InvalidOperationException` that names them.

```csharp
var store = await BsyncSqliteLocalStore<Note>.OpenAsync(
    new BsyncSqliteLocalStoreOptions { DataSource = Path.Combine(appData, "replica.db"), Collection = "notes" },
    AppJsonContext.Default.Note);

var identity = await store.GetReplicaIdentityAsync();          // stable replica id + incarnation
var clock = new BsyncHybridLogicalClock(identity.Incarnation);      // a copied database gets a new incarnation
var engine = new BsyncEngine<Note>(store, transport, clock, BsyncDocumentCloner.Json(AppJsonContext.Default.Note));
```

Every store update is one SQLite transaction (WAL, `synchronous=FULL` by default). Acknowledged local
writes survive process termination (tested by killing a writer process); power loss is not tested. Call
`BeginNewIncarnationAsync` when a database file may have been copied or restored from a device backup.
Not for Blazor WebAssembly; use the IndexedDB store there. Store schemas are versioned and upgrade in place on
first open (pending work is kept); a database written by a newer version of the app is refused, not
modified.

## Blazor: one component, every render mode

Components inject `IBsyncCollection<T>` and never depend on the render mode:

```razor
@inject IBsyncCollection<Note> Notes
...
var result = await Notes.SaveAsync(note);   // SavedLocally (WebAssembly/native) or AcceptedByServer (server)
using var subscription = Notes.Subscribe(() => InvokeAsync(ReloadAsync));
```

Each runtime registers the implementation that fits it:

```csharp
// Server project (Interactive Server, prerendering, static SSR): calls the authority in-process as the user.
builder.Services.AddServerSyncCollection<Note>(_ => authority, BsyncDocumentCloner.Json(AppJson.Default.Note),
    user => user.FindFirst("tenant")?.Value);

// WebAssembly client project: an IndexedDB replica per account, synced over HTTP by one tab.
builder.Services.AddBrowserSyncCollection<Note>("notes", AppJson.Default.Note,
    (sp, account) => new BsyncHttpSyncTransport<Note>(http, transportOptions, BsyncJsonTypes<Note>.From(AppJson.Default)),
    resolveAccount: (sp, ct) => /* signed-in user id */);
```

`Capabilities` says what the host can do (offline writes, server-confirmed writes, live updates),
`Status` reports `Synced`, `Syncing`, `Offline`, `Follower`, `Paused`, `AttentionRequired` and so on, and
`GetItemStatusAsync(id)` tells whether one document is still pending, rejected or conflicted.
`GetConflictsAsync`, `ResolveConflictAsync` and `DiscardConflictAsync` expose kept conflicts to components
(the samples' `NotesPanel` offers "Keep mine" / "Keep theirs"). See `src/Samples/Bsync.Samples.WebApp` for all
four render modes side by side.

Apps with many collections give each session a `Coordination` on one `BsyncCoordinator`: it limits how many sync at
once, syncs parents before children (`DependsOn`), shares one hint stream (`BsyncHttpSyncHints.Multiplexed`, served by
`MapBitBsyncCollections`), and reports one aggregate `Status`. To wait for sync, call `SyncAsync` with a goal:

```csharp
var result = await notes.SyncAsync(BsyncGoal.Complete, TimeSpan.FromSeconds(10));    // everything uploaded and pulled
var receipt = await engine.WriteAsync(order);
await coordinator.SyncAsync(BsyncGoal.Accepted(order.Id, receipt.LocalRevision), TimeSpan.FromSeconds(5), ["orders"]);
hub.On<string>("changed", coordinator.Hint);                                        // your own real-time hub as hints
```

Browser sessions sync after each local write, when the browser comes back online or the tab becomes visible,
when the server announces a change over its Server-Sent Events hint stream, and on an interval as a safety
net. Hints only make things faster: losing them never loses data. If your app has a service worker, do not
let it proxy `/sync/` requests; a proxied hint stream blocks service-worker updates.

## Durable storage in the browser (IndexedDB)

```csharp
var store = await BsyncIndexedDbLocalStore<Note>.OpenAsync(jsRuntime,
    new BsyncIndexedDbStoreOptions { DatabaseName = $"bsync-{userId}", Collection = "notes" },
    AppJsonContext.Default.Note);

// Only one tab should run the sync loop; others read and write locally.
await using var lease = await BsyncIndexedDbReplicaLease.TryAcquireAsync(jsRuntime, $"bsync-{userId}");
```

Open it only once the WebAssembly runtime is interactive (never during prerendering). Writes from several
tabs are safe: every update commits in one IndexedDB transaction and only if no other tab changed the same
records first. Failures (IndexedDB missing, quota, an upgrade from another tab) surface as
`BsyncLocalStoreUnavailableException`. See `src/Samples/Bsync.Samples.Notes.Client` for a complete offline PWA.

The browser recipe asks for persistent storage when it opens a replica and reports the answer in
`BsyncStatus.PersistentStorage`; without it, a browser may delete the replica under storage pressure.

### Signing out on a shared device

```csharp
if (session.Status.Pending > 0) { /* warn: unsynced changes will be lost */ }
await coordinator.DeleteReplicasAsync(account);   // or session.DeleteReplicaAsync(account) for one collection
```

Replication of the account stops, its replicas are closed, and `BsyncSessionOptions.DeleteReplica` removes the files
(the browser recipe deletes the account's IndexedDB database; native apps call `BsyncSqliteStorePool.DeleteDatabaseAsync`
and delete their own blob files). Nothing is deleted on the server.

### Encryption at rest

Native apps reference `SQLitePCLRaw.bundle_e_sqlcipher` instead of `SQLitePCLRaw.bundle_e_sqlite3` (never both) next
to `Bsync.Storage.Sqlite` and pass a 32-byte key kept in the platform's protected store; browser apps pass a key to `BsyncIndexedDbStoreOptions.EncryptionKey`:

```csharp
var store = await BsyncSqliteLocalStore<Note>.OpenAsync(new BsyncSqliteLocalStoreOptions
{
    DataSource = path, Collection = "notes", EncryptionKey = keyFromSecureStorage,   // BsyncSqliteEncryption.NewKey() once
}, AppJson.Default.Note);
```

A wrong or missing key fails explicitly; it never opens an empty replica. See
[ADR-016](architecture.md#adr-016-encryption-at-rest-and-replica-wipe) for the threat model and what stays readable.

## A durable server: PostgreSQL

```csharp
var dataSource = NpgsqlDataSource.Create(connectionString);
var authority = await BsyncPostgreSqlSyncAuthority<Note>.CreateAsync(new()
{
    DataSource = dataSource, DocumentType = AppJson.Default.Note, Collection = "notes",
});
app.MapBitBsyncCollection("notes", authority, json, endpointOptions).RequireAuthorization();
```

- One instance serves every tenant: the caller's scope selects its feed.
- Any number of server processes may share the database; commit hints reach clients of every process through
  `LISTEN`/`NOTIFY`.
- After restoring a backup, call `BeginNewEpochAsync(versionFloor)`. For retention, use `PurgeTombstonesAsync`
  and `PurgeReceiptsAsync`.
- Tests: `BSYNC_POSTGRES="Host=...;Username=...;Password=..." dotnet test src/Tests/Bsync.Tests.PostgreSql`.

## A durable server on your SQL Server database

The authority keeps its tables in a `bsync` schema of the application's own database, so the application's tables
and the replication feed commit together (ADR-014):

```csharp
var authority = await BsyncSqlServerSyncAuthority<Note>.CreateAsync(new()
{
    ConnectionString = connectionString, DocumentType = AppJson.Default.Note, Collection = "notes",
    WriteHandler = new NoteRules(),            // optional: runs in the authority's transaction
});
app.MapBitBsyncCollection("notes", authority, json, endpointOptions).RequireAuthorization();
```

A write handler sees each replicated write that would be accepted, with the open connection and transaction. It
can write the application's tables, return a canonical document (for example with a server-computed field), or
answer conflict, reject (a stable error code the replica keeps) or retry later:

```csharp
sealed class NoteRules : IBsyncWriteHandler<Note>
{
    public async ValueTask<BsyncWriteDecision<Note>> HandleAsync(BsyncWriteContext<Note> write, CancellationToken ct)
    {
        if (write.Submitted.Title.Length > 200) return BsyncWriteDecision<Note>.Reject("title-too-long");
        await SaveToDomainTableAsync((SqlConnection)write.Connection!, (SqlTransaction)write.Transaction!, write.Submitted, ct);
        write.Submitted.WordCount = Count(write.Submitted.Body);   // reaches every replica
        return BsyncWriteDecision<Note>.Accept(write.Submitted);
    }
}
```

Server-originated changes go through the publisher, optionally in the application's transaction (EF Core shown):

```csharp
await using var transaction = await db.Database.BeginTransactionAsync();
db.Prices.Add(price);
await db.SaveChangesAsync();
await authority.UpsertAsync(tenant, new PriceDocument { Id = price.Id, Amount = price.Amount }, transaction.GetDbTransaction());
await transaction.CommitAsync();
authority.NotifyCommitted(new BsyncAuthorityCommit(tenant, [price.Id]));   // optional: prompt hint
```

`ReplaceScopeAsync(scope, documents)` rebuilds a projection: unchanged documents keep their version (a rebuild of
10,000 unchanged documents adds no feed entry) and documents no longer listed become tombstones. Commits by other
server processes are announced by polling the feed heads (`CommitPollInterval`, default 5 s) or by calling
`NotifyCommitted` from your own message bus. After a restore call `BeginNewEpochAsync(versionFloor)`.
A complete example with EF Core, bearer tokens and two kinds of clients: `src/Samples/Bsync.Samples.Tasks.Server`.
Actions that must run exactly once (complete, approve, send) are modeled as immutable intents executed by a write
handler; see [the intents pattern](guide.md#intents-and-recoverable-work), which the Tasks sample implements. Files attached to
documents are uploaded before the document and transferred resumably; see [the attachments pattern](guide.md#attachments-and-managed-content).
Sets of files that must switch version together are [bundles](guide.md#attachments-and-managed-content).
Tests: `BSYNC_SQLSERVER="Server=(localdb)\MSSQLLocalDB;Integrated Security=true" dotnet test src/Tests/Bsync.Tests.SqlServer`.

## Native apps (WPF, .NET MAUI)

`src/Samples/Bsync.Samples.Hybrid.Wpf` and `src/Samples/Bsync.Samples.Hybrid.Maui` host the same `NotesPanel` in a
`BlazorWebView`, with a SQLite replica registered through `AddLocalSyncCollection`. Sync pauses while the window
is minimized or the app is in the background. Both have a `--smoke` mode that the tests use to drive the real UI.

MAUI apps can copy the `MauiSync` recipe from the MAUI sample
([`MauiSync.cs`](../src/Samples/Bsync.Samples.Hybrid.Maui/MauiSync.cs), see [guide.md#maui-and-native-background](guide.md#maui-and-native-background));
it uses only public `Bsync` API:

```csharp
builder.Services.AddLocalSyncCollection<Note>(_ => new BsyncSessionOptions<Note> { /* ... */ }.UseMauiLifecycle());
var key = await SecureReplicaKeys.GetOrCreateAsync(account);          // for an encrypted SQLite replica
var result = await MauiSync.RunInBackgroundAsync(session, account, TimeSpan.FromSeconds(25));   // from a background task
```

`UseMauiLifecycle` syncs when internet access returns and pauses and resumes with the app's window.
`RunInBackgroundAsync` is the body of an Android `WorkManager` worker or an iOS `BGTaskScheduler` task. Registering
those tasks is platform code in the app, and it has not been verified here.

## Serving and calling over HTTP

Server (ASP.NET Core):

```csharp
var json = BsyncJsonTypes<Note>.From(AppJsonContext.Default);   // context declares the 4 protocol types
var authority = new BsyncScopedAuthority<Note>(
    scope => new BsyncInMemorySyncServer<Note>(serverOptions),         // one isolated authority per tenant
    new BsyncAuthorityLimits(MaxOperationsPerPush: 1000, MaxPageSize: 1000));

app.MapBitBsyncCollection("notes", authority, json, new BsyncEndpointOptions
{
    SupportedSchemas = new HashSet<string> { "notes-v1" },
    ResolveScope = http => http.User.FindFirst("tenant")?.Value, // from authenticated claims only
}).RequireAuthorization();
```

Client (WebAssembly or native):

```csharp
var transport = new BsyncHttpSyncTransport<Note>(httpClient,
    new BsyncHttpSyncTransportOptions { Collection = "notes", SchemaId = "notes-v1" }, json);
```

Errors surface as `BsyncResetRequiredException` (handled by the engine), `BsyncProtocolException`, or
`BsyncTransportException` with `ErrorCode`, `IsTransient` and `RetryAfter`. Server-rendered code calls the
same authority in-process with `new BsyncInProcessTransport<Note>(authority, new BsyncCallContext(user, scope))`,
so authorization is identical. `CanRead`/`CanWrite` hooks on the reference authority filter and authorize
per document. For a durable authority see [A durable server: PostgreSQL](#a-durable-server-postgresql).

## When something goes wrong

- A rejected change stays parked: list it with `GetRejectedAsync`, fix the cause, then `RetryRejectedAsync`
  (a new operation), or `RevertAsync` to go back to the server state. Components use
  `IBsyncCollection.RetryAsync`/`RevertAsync`.
- `ExportLocalChangesAsync`/`ImportLocalChangesAsync` move unsynchronized work, with its operation ids, to
  another store.
- A damaged SQLite file: `BsyncSqliteStoreRecovery.CheckAsync(path)`, then `RebuildAsync(path)`. The rebuild moves
  the file aside (never deletes it), keeps every readable record with local work, and resyncs the rest.

See [guide.md#disaster-recovery-and-stuck-replicas](guide.md#disaster-recovery-and-stuck-replicas) for server restores,
retention, schema roll-outs and the full runbook.

## Observability

Traces and metrics use the .NET built-ins: `ActivitySource`/`Meter` named `Bsync` (client engine) and the
`Bsync.Server` meter (endpoints). The session and endpoints log through `ILogger`. Nothing records document
contents or ids.

```csharp
builder.Services.AddOpenTelemetry()
    .WithTracing(t => t.AddSource(BsyncDiagnostics.SourceName))
    .WithMetrics(m => m.AddMeter(BsyncDiagnostics.SourceName, BsyncEndpoints.MeterName));
```

Instruments, tags and alert suggestions: [guide.md#observability](guide.md#observability).
Benchmark results: [guide.md#benchmarks](guide.md#benchmarks).

## Testing your own store or authority

The `Bsync` package carries, in namespace `Bsync.Testing`, the conformance suites that every provider in this repository passes. They have
no test-framework dependency; wrap each case in your framework's test:

```csharp
// An authority: implement IBsyncAuthorityConformanceDriver (create an empty authority from BsyncAuthorityConformanceOptions,
// and optionally purge/new-epoch operations), then run every case its capabilities allow.
foreach (var conformanceCase in BsyncAuthorityConformance.CasesFor(driver.Capabilities))
    await conformanceCase.RunAsync(driver);

// The same cases over HTTP: serve each authority with MapBitBsyncCollection and let the driver connect to it.
var overHttp = new BsyncHttpAuthorityDriver(driver, (authority, ct) => StartMyServerAsync(authority, ct));

// A local store.
foreach (var conformanceCase in BsyncLocalStoreConformance.Cases)
    await conformanceCase.RunAsync(() => OpenEmptyStoreAsync());
```

`BsyncInMemoryAuthorityDriver` is the reference driver. Provider-specific drills (delayed commits, several processes,
crashes, restores from a real backup) are not part of the public suites; see `src/Tests/Bsync.Tests.PostgreSql` for
the PostgreSQL ones.

## The demo

`src/Samples/Bsync.Demo` is a Blazor WebAssembly playground that simulates several devices in one browser
tab, each with its own engine and clock, talking to one in-process server. Nothing is persisted.

- **Playground** (`/playground`): create, edit and delete notes per device; toggle devices offline.
- **Conflict Lab** (`/conflicts`): force concurrent edits and compare conflict strategies.
- **Clock Explorer** (`/clock`): visualize HLC timestamp generation.

```bash
dotnet run --project src/Samples/Bsync.Demo
```

## Building and testing

```bash
dotnet build src/Bsync.slnx -c Release
dotnet test src/Tests/Bsync.Tests -c Release                      # unit, conformance, HTTP, Blazor, recovery
BSYNC_POSTGRES="Host=localhost;Username=postgres;Password=..." dotnet test src/Tests/Bsync.Tests.PostgreSql -c Release
BSYNC_SQLSERVER="Server=(localdb)\MSSQLLocalDB;Integrated Security=true" dotnet test src/Tests/Bsync.Tests.SqlServer -c Release
dotnet publish src/Samples/Bsync.Demo -c Release                              # optional
dotnet publish src/Samples/Bsync.Demo -c Release -p:RunAOTCompilation=true    # needs the wasm-tools workload
```

Browser and desktop tests (download Playwright's Chromium, Firefox and WebKit on first run, about 500 MB). They
also run the WPF sample on Windows, the MAUI sample with `-p:BuildMauiSample=true`, and the multi-process
PostgreSQL test when `BSYNC_POSTGRES` is set:

```bash
dotnet test src/Tests/Bsync.Tests.Browser -c Release
dotnet test src/Tests/Bsync.Tests.Browser -c Release -p:BrowserHostAot=true   # same tests, WebAssembly AOT build
```

A change to a package's public API fails `PublicApiTests` until the baseline in `src/Tests/api` is regenerated on purpose
(`BSYNC_UPDATE_API=1 dotnet test src/Tests/Bsync.Tests --filter PublicApiTests`) and reviewed. `dotnet pack` builds
the six library packages; nothing is published from this repository's tooling.
CI: the [Bsync workflow](../../.github/workflows/bsync.yml) (Windows, Linux and macOS unit tests, PostgreSQL, SQL
Server, browser tests, pack and package consumers) and [`bsync-nightly.yml`](../../.github/workflows/bsync-nightly.yml)
(nightly `-preview` pack, not published).

Consume the packages exactly as a NuGet user would (no project references; `src/Tests/PackageConsumers/nuget.config` takes
`Bsync*` only from `artifacts/packages`):

```bash
for p in Bsync Bsync.Blazor Bsync.Server.AspNetCore Bsync.Server.PostgreSql Bsync.Server.SqlServer Bsync.Storage.Sqlite; do
  dotnet pack src/Bsync/$p -c Release -o artifacts/packages -p:VersionSuffix=local; done
dotnet test src/Tests/PackageConsumers/Bsync.PackageConsumer.Tests -c Release -p:BsyncPackageVersion=0.6.0-local
dotnet publish src/Tests/PackageConsumers/Bsync.PackageConsumer.Web -c Release -p:BsyncPackageVersion=0.6.0-local -o artifacts/consumer-web
dotnet artifacts/consumer-web/Bsync.PackageConsumer.Web.dll --smoke
```

Run the notes sample: `dotnet run --project src/Samples/Bsync.Samples.Notes.Server` (the offline service worker
is active only in a published build).

Test display names carry invariant (`I04`) and catalogue (`T11`) ids, for example:

```bash
dotnet test src/Bsync.slnx --filter "DisplayName~I04"
```

## Project layout

```
src/Bsync.slnx                          Solution
src/Bsync/                              Library projects (the packages)
src/Bsync/Bsync/                        Core: engine, clock, conflicts, storage/transport contracts, in-memory
                                        reference store and authority, HTTP client transport (Bsync.Transport),
                                        and the UI-independent client (Bsync.Client: IBsyncCollection, local session
                                        loop, AddLocalSyncCollection) for Blazor WebAssembly/Hybrid, MAUI, WPF,
                                        WinForms, Avalonia and console hosts
src/Bsync/Bsync.Storage.Sqlite/         Durable SQLite store for native hosts (MAUI, WPF, WinForms, console),
                                        plain or encrypted (SQLCipher) depending on the app's native bundle
src/Bsync/Bsync.Server.AspNetCore/      ASP.NET Core endpoints for the protocol over any IBsyncAuthority
src/Bsync/Bsync.Server.PostgreSql/      Durable PostgreSQL authority (Npgsql)
src/Bsync/Bsync.Server.SqlServer/       Durable SQL Server authority on the application's database (Microsoft.Data.SqlClient)
src/Bsync/Bsync/Testing/                Public conformance suites for stores and authorities (namespace
                                        Bsync.Testing), with in-memory and HTTP authority drivers (framework-free;
                                        store cases also run in browsers)
src/Bsync/Bsync.Blazor/                 Blazor integration: durable browser store (Bsync.Blazor.IndexedDb, with a
                                        multi-tab replication lease, AddBrowserSyncCollection) and the
                                        server-connected collection (AddServerSyncCollection)
src/Samples/                            Samples and the demo
src/Samples/Bsync.Samples.Shared/       Note model + NotesPanel component shared by the samples
src/Samples/Bsync.Samples.Notes.*       Offline-capable notes PWA: ASP.NET Core server + WebAssembly client
src/Samples/Bsync.Samples.WebApp*       Blazor Web App: one component in static SSR, Server, WebAssembly and Auto
src/Samples/Bsync.Samples.Tasks.*       Relational system of record: EF Core on SQL Server, write handler, publisher,
                                        bearer tokens; console (SQLite) and WebAssembly (IndexedDB) clients
src/Samples/Bsync.Samples.Hybrid.Wpf/   WPF Blazor Hybrid app: SQLite replica, same NotesPanel
src/Samples/Bsync.Samples.Hybrid.Maui/  .NET MAUI Blazor Hybrid app (Windows target; needs the maui-windows workload)
src/Samples/Bsync.Demo/                 Blazor WebAssembly playground simulating several devices in one tab
src/Tests/                              Tests, test hosts and benchmarks
src/Tests/Bsync.Tests/                  MSTest tests: unit, regression, provider conformance, wire fixtures,
                                        fault injection, process-kill, seeded randomized convergence
src/Tests/Bsync.Tests.PostgreSql/       Authority conformance and PostgreSQL-specific tests (needs BSYNC_POSTGRES)
src/Tests/Bsync.Tests.SqlServer/        Authority conformance and SQL Server-specific tests (needs BSYNC_SQLSERVER)
src/Tests/Bsync.Tests.Browser/          Playwright tests (Chromium, Firefox, WebKit) and their WASM harness
src/Tests/Bsync.Tests.CrashHost/        Helper process the tests kill mid-write
src/Tests/Bsync.Benchmarks/             BenchmarkDotNet workloads (docs/guide.md#benchmarks)
src/Tests/api/                          Public API baselines checked by PublicApiTests
src/Tests/PackageConsumers/             Projects that use only the packed packages (CI pack job)
docs/                                   Implementation plan, architecture decisions, invariants, protocol, compatibility
```
