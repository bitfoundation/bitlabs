using System.Data.Common;
using Bsync.Clocks;
using Bsync.Protocol;
using Bsync.Server;
using Bsync.Server.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore;
using Xunit;

namespace Bsync.Tests.TestSupport;

/// <summary>The application's own table of notes, with a tenant column (D9).</summary>
public sealed class NoteRow
{
    public string Id { get; set; } = string.Empty;

    public string Tenant { get; set; } = string.Empty;

    public string Title { get; set; } = string.Empty;

    public string Body { get; set; } = string.Empty;
}

/// <summary>The application's DbContext (D9).</summary>
public sealed class NoteDb(DbContextOptions<NoteDb> options) : DbContext(options)
{
    public DbSet<NoteRow> Notes => Set<NoteRow>();

    protected override void OnModelCreating(ModelBuilder modelBuilder) =>
        modelBuilder.Entity<NoteRow>(row =>
        {
            row.ToTable("note_rows");
            row.HasKey(r => r.Id);
            row.Property(r => r.Id).HasMaxLength(64);
            row.Property(r => r.Tenant).HasMaxLength(64);
        });
}

/// <summary>
/// D9 on a database authority: replicated writes reach the application's EF entity set in the sync transaction, and the
/// application's own EF changes reach the feed in theirs. Each provider supplies its authority and EF provider.
/// </summary>
public abstract class EntityFrameworkConformance : IAsyncLifetime
{
    protected static readonly SyncEntitySet<Note, NoteRow> Rows = new()
    {
        ScopeOf = row => row.Tenant,
        AssignScope = (row, scope) => row.Tenant = scope,
    };

    private static readonly SyncCallContext Team = new(new System.Security.Claims.ClaimsPrincipal(), "team");

    /// <summary>Creates the provider's database.</summary>
    protected abstract Task CreateDatabaseAsync();

    /// <summary>Drops it.</summary>
    protected abstract Task DropDatabaseAsync();

    /// <summary>An authority on the database with <paramref name="handler"/>.</summary>
    protected abstract Task<ISyncAuthority<Note>> AuthorityAsync(ISyncWriteHandler<Note>? handler);

    /// <summary>EF options on <paramref name="connection"/>, or on a new connection of the database.</summary>
    protected abstract DbContextOptions<NoteDb> Options(DbConnection? connection = null);

    public async Task InitializeAsync()
    {
        await CreateDatabaseAsync();
        await using var db = new NoteDb(Options());
        var script = string.Join('\n', db.Database.GenerateCreateScript().Split('\n').Where(line => line.Trim() != "GO"));
        await db.Database.ExecuteSqlRawAsync(script);
    }

    public Task DisposeAsync() => DropDatabaseAsync();

    private Task<ISyncAuthority<Note>> WithHandlerAsync() =>
        AuthorityAsync(new EntityFrameworkWriteHandler<Note, NoteRow, NoteDb>(connection => new NoteDb(Options(connection)), Rows));

    private static PushRequest<Note> Write(string operation, string id, long? baseVersion, string title, bool deleted = false) =>
        new([new PushOperation<Note>(operation, id, baseVersion, new Note { Id = id, Title = title, Deleted = deleted, UpdatedAt = new HlcTimestamp(SystemPhysicalClock.Instance.NowMilliseconds(), 0, "n") })]);

    private async Task<NoteRow?> RowAsync(string id)
    {
        await using var db = new NoteDb(Options());
        return await db.Notes.AsNoTracking().SingleOrDefaultAsync(r => r.Id == id);
    }

    private static async Task<Dictionary<string, Note>> FeedAsync(ISyncAuthority<Note> authority, string scope = "team")
    {
        var result = await authority.PullAsync(new SyncCallContext(new System.Security.Claims.ClaimsPrincipal(), scope), new PullRequest(Checkpoint.Start, 100));
        return result.Changes.ToDictionary(c => c.Document.Id, c => c.Document);
    }

    [Fact(DisplayName = "D9: replicated writes add, change and remove the application's EF rows in the caller's scope")]
    public async Task ReplicatedWritesReachTheEntitySet()
    {
        var authority = await WithHandlerAsync();
        await using var _ = (IAsyncDisposable)authority;

        var created = (await authority.PushAsync(Team, Write("o1", "n1", null, "first"))).Outcomes.Single();
        var row = await RowAsync("n1");
        var changed = (await authority.PushAsync(Team, Write("o2", "n1", created.Version, "second"))).Outcomes.Single();
        var title = (await RowAsync("n1"))?.Title;
        var removed = (await authority.PushAsync(Team, Write("o3", "n1", changed.Version, "second", deleted: true))).Outcomes.Single();

        Assert.Equal([PushOutcomeKind.Accepted, PushOutcomeKind.Accepted, PushOutcomeKind.Accepted], [created.Kind, changed.Kind, removed.Kind]);
        Assert.Equal(("team", "first"), (row!.Tenant, row.Title));
        Assert.Equal("second", title);
        Assert.Null(await RowAsync("n1"));
    }

    [Fact(DisplayName = "D9: a replica cannot write a row that belongs to another scope")]
    public async Task OtherScopesRowsAreRefused()
    {
        var authority = await WithHandlerAsync();
        await using var _ = (IAsyncDisposable)authority;
        await using (var db = new NoteDb(Options()))
        {
            db.Notes.Add(new NoteRow { Id = "x", Tenant = "other", Title = "theirs" });
            await db.SaveChangesAndPublishAsync(SyncProjection.For(Rows, (ISyncPublisher<Note>)authority));
        }

        var outcome = (await authority.PushAsync(Team, Write("o1", "x", null, "mine"))).Outcomes.Single();

        Assert.Equal((PushOutcomeKind.Rejected, PushErrorCodes.Forbidden), (outcome.Kind, outcome.ErrorCode));
        Assert.Equal("theirs", (await RowAsync("x"))!.Title);
    }

    [Theory(DisplayName = "D9: the application's EF changes reach the feed in their transaction, and a rollback publishes nothing")]
    [InlineData(true)]
    [InlineData(false)]
    public async Task ApplicationChangesArePublished(bool commit)
    {
        var authority = await AuthorityAsync(handler: null);
        await using var _ = (IAsyncDisposable)authority;
        var projection = SyncProjection.For(Rows, (ISyncPublisher<Note>)authority);
        await using (var db = new NoteDb(Options()))
        {
            db.Notes.Add(new NoteRow { Id = "a", Tenant = "team", Title = "kept" });
            db.Notes.Add(new NoteRow { Id = "b", Tenant = "team", Title = "removed later" });
            await db.SaveChangesAndPublishAsync(projection);
            (await db.Notes.SingleAsync(r => r.Id == "a")).Title = "changed";
            db.Notes.Remove(await db.Notes.SingleAsync(r => r.Id == "b"));
            await db.SaveChangesAndPublishAsync(projection);

            await using var transaction = await db.Database.BeginTransactionAsync();
            db.Notes.Add(new NoteRow { Id = "c", Tenant = "team", Title = "in a transaction" });
            await db.SaveChangesAndPublishAsync(projection);
            if (commit)
            {
                await transaction.CommitAsync();
            }
            else
            {
                await transaction.RollbackAsync();
            }
        }

        var feed = await FeedAsync(authority);

        Assert.Equal("changed", feed["a"].Title);
        Assert.True(feed["b"].Deleted);
        Assert.Equal(commit, feed.ContainsKey("c"));
        Assert.Empty(await FeedAsync(authority, "other"));
    }
}
