using System.Diagnostics;
using Bsync.Clocks;
using Bsync.Protocol;
using Bsync.Server;
using Bsync.Server.PostgreSql;
using Bsync.Storage;
using Bsync.Tests.TestSupport;
using Npgsql;
using Xunit;

namespace Bsync.Tests.PostgreSql;

/// <summary>Runs only where <c>pg_dump</c> and <c>pg_restore</c> are found (on PATH or in <c>BSYNC_PG_BIN</c>).</summary>
public sealed class PgToolsFactAttribute : FactAttribute
{
    public PgToolsFactAttribute()
    {
        if (PostgreSqlRestoreDrillTests.Tool("pg_dump") is null || PostgreSqlRestoreDrillTests.Tool("pg_restore") is null)
        {
            Skip = "The restore drill needs pg_dump and pg_restore on PATH or in BSYNC_PG_BIN.";
        }
    }
}

/// <summary>
/// O6, T35: the documented restore procedure, with the real tools: dump, keep writing, restore the dump into a new
/// database, start a new epoch above everything issued. Replicas reset, keep their pending edits, and no version is
/// reissued.
/// </summary>
public sealed class PostgreSqlRestoreDrillTests : IAsyncLifetime
{
    private PostgresDatabase _database = null!;

    public async Task InitializeAsync() => _database = await PostgresDatabase.CreateAsync();

    public async Task DisposeAsync() => await _database.DisposeAsync();

    internal static string? Tool(string name)
    {
        var file = OperatingSystem.IsWindows() ? name + ".exe" : name;
        var folders = (Environment.GetEnvironmentVariable("BSYNC_PG_BIN") is { Length: > 0 } bin ? [bin] : Array.Empty<string>())
            .Concat((Environment.GetEnvironmentVariable("PATH") ?? string.Empty).Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries));
        return folders.Select(folder => Path.Combine(folder, file)).FirstOrDefault(File.Exists);
    }

    private static async Task RunAsync(string tool, params string[] arguments)
    {
        var connection = new NpgsqlConnectionStringBuilder(PostgresDatabase.AdminConnectionString);
        var start = new ProcessStartInfo(Tool(tool)!) { RedirectStandardError = true, RedirectStandardOutput = true };
        foreach (var argument in arguments.Concat(["-h", connection.Host!, "-p", connection.Port.ToString(System.Globalization.CultureInfo.InvariantCulture), "-U", connection.Username!]))
        {
            start.ArgumentList.Add(argument);
        }

        start.Environment["PGPASSWORD"] = connection.Password;
        using var process = Process.Start(start)!;
        var errors = await process.StandardError.ReadToEndAsync();
        await process.WaitForExitAsync();
        Assert.True(process.ExitCode == 0, $"{tool} failed: {errors}");
    }

    /// <summary>Points at the authority of the moment, as a load balancer does across a restore.</summary>
    private sealed class Routed : ISyncAuthority<Note>
    {
        public ISyncAuthority<Note> Target { get; set; } = null!;

        public AuthorityLimits Limits => Target.Limits;

        public Task<PullResult<Note>> PullAsync(SyncCallContext context, PullRequest request, CancellationToken cancellationToken = default) =>
            Target.PullAsync(context, request, cancellationToken);

        public Task<PushResult<Note>> PushAsync(SyncCallContext context, PushRequest<Note> request, CancellationToken cancellationToken = default) =>
            Target.PushAsync(context, request, cancellationToken);
    }

    private static TestReplica Replica(ISyncAuthority<Note> authority, string node) =>
        new(InMemorySyncServerRef.Create(), node, physicalClock: SystemPhysicalClock.Instance, transport: _ => new InProcessTransport<Note>(authority));

    [PgToolsFact(DisplayName = "O6 T35 I14: pg_dump and pg_restore, then a new epoch with a version floor: replicas reset, keep pending edits, and no version is reissued")]
    public async Task DumpAndRestoreDrill()
    {
        var dump = Path.Combine(Path.GetTempPath(), $"bsync-drill-{Guid.NewGuid():N}.dump");
        var restoredName = _database.Name + "_restored";
        var routed = new Routed();
        try
        {
            long floor;
            await using (var original = await _database.AuthorityAsync())
            {
                routed.Target = original;
                var writer = Replica(routed, "writer");
                var reader = Replica(routed, "reader");
                var editor = Replica(routed, "editor");
                await writer.Engine.WriteAsync(new Note { Id = "kept", Title = "in the dump" });
                await writer.Engine.SyncAsync();
                await editor.Engine.SyncAsync();

                await RunAsync("pg_dump", "-Fc", "-f", dump, _database.Name);

                await writer.Engine.WriteAsync(new Note { Id = "lost", Title = "after the dump" });
                await writer.Engine.SyncAsync();
                await reader.Engine.SyncAsync(); // the reader saw a version the restore loses
                floor = await original.GetHighestVersionAsync("default") + 1000;
                await editor.Engine.WriteAsync(new Note { Id = "kept", Title = "edited offline" }); // pending across the restore

                await using (var admin = new NpgsqlConnection(PostgresDatabase.AdminConnectionString))
                {
                    await admin.OpenAsync();
                    await new NpgsqlCommand($"CREATE DATABASE {restoredName}", admin).ExecuteNonQueryAsync();
                }

                await RunAsync("pg_restore", "-d", restoredName, dump);
                await using var source = NpgsqlDataSource.Create(new NpgsqlConnectionStringBuilder(_database.ConnectionString) { Database = restoredName }.ConnectionString);
                await using var restored = await PostgreSqlSyncAuthority<Note>.CreateAsync(new PostgreSqlSyncAuthorityOptions<Note>
                {
                    DataSource = source,
                    DocumentType = NoteJsonContext.Default.Note,
                    Collection = "notes",
                    PhysicalClock = SystemPhysicalClock.Instance,
                });
                await restored.BeginNewEpochAsync(floor);
                routed.Target = restored;

                var pulled = await reader.Engine.SyncAsync();
                var edited = await editor.Engine.SyncAsync();

                Assert.True(pulled.IsComplete && edited.IsComplete);
                Assert.True(await reader.Engine.GetAsync("lost") is null or { MissingAfterReset: true }); // the reset hides what the restore lost
                var kept = (await restored.GetAsync(SyncCallContext.Anonymous, "kept"))!;
                Assert.Equal("edited offline", kept.Document.Title); // the pending edit survived the reset
                Assert.True(kept.Version > floor); // no version is reissued
                await reader.Engine.SyncAsync();
                Assert.Equal("edited offline", (await reader.Engine.GetAsync("kept"))!.Current.Title);
            }
        }
        finally
        {
            File.Delete(dump);
            await using var admin = new NpgsqlConnection(PostgresDatabase.AdminConnectionString);
            await admin.OpenAsync();
            NpgsqlConnection.ClearAllPools();
            await new NpgsqlCommand($"DROP DATABASE IF EXISTS {restoredName} WITH (FORCE)", admin).ExecuteNonQueryAsync();
        }
    }
}
