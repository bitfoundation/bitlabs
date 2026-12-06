using System.Security.Claims;
using Bsync.Blazor;
using Bsync.Client;
using Bsync.Clocks;
using Bsync.Protocol;
using Bsync.Server;
using Bsync.Tests.TestSupport;
using Xunit;

namespace Bsync.Tests.Blazor;

/// <summary>
/// Plan item P15: a server-connected collection reads only the pages a default-order query needs, counts without keeping
/// the scope (so beyond the scan limit), and coalesces a burst of commits into one change notification.
/// </summary>
public sealed class ServerCollectionScaleTests
{
    /// <summary>A read-only authority over <paramref name="count"/> synthetic documents, counting list calls.</summary>
    private sealed class Synthetic(int count) : ISyncAuthority<Note>, ISyncDocumentReader<Note>
    {
        public int Lists;

        public AuthorityLimits Limits { get; } = new(100, 1000);

        private static string Id(int i) => $"n{i:D6}";

        public Task<StoredDocument<Note>?> GetAsync(SyncCallContext context, string id, CancellationToken cancellationToken = default) =>
            Task.FromResult<StoredDocument<Note>?>(null);

        public Task<IReadOnlyList<StoredDocument<Note>>> ListAsync(SyncCallContext context, int limit, string? afterId = null, CancellationToken cancellationToken = default)
        {
            Interlocked.Increment(ref Lists);
            var start = afterId is null ? 0 : int.Parse(afterId[1..], System.Globalization.CultureInfo.InvariantCulture) + 1;
            IReadOnlyList<StoredDocument<Note>> page = [.. Enumerable.Range(start, Math.Max(0, Math.Min(limit, count - start)))
                .Select(i => new StoredDocument<Note>(new Note { Id = Id(i), Title = i % 2 == 0 ? "even" : "odd" }, i + 1))];
            return Task.FromResult(page);
        }

        public Task<PullResult<Note>> PullAsync(SyncCallContext context, PullRequest request, CancellationToken cancellationToken = default) =>
            throw new NotSupportedException();

        public Task<PushResult<Note>> PushAsync(SyncCallContext context, PushRequest<Note> request, CancellationToken cancellationToken = default) =>
            throw new NotSupportedException();
    }

    private static ServerSyncCollection<Note> Collection(ISyncAuthority<Note> authority, TimeSpan? delay = null) =>
        new(authority,
            _ => Task.FromResult(new SyncCallContext(new ClaimsPrincipal(new ClaimsIdentity([new Claim(ClaimTypes.Name, "alice")], "test")), "default")),
            new HybridLogicalClock("server", new ManualClock(1_000)),
            NoteJson.Clone)
        {
            ChangeNotificationDelay = delay ?? TimeSpan.FromMilliseconds(50),
        };

    [Fact(DisplayName = "P15: a default-order query reads only the pages it needs")]
    public async Task DefaultOrderQueryStopsEarly()
    {
        var authority = new Synthetic(5000);
        using var collection = Collection(authority);

        var first = await collection.QueryAsync(new SyncQuery<Note> { Where = n => n.Title == "odd", Skip = 2, Limit = 10 });

        Assert.Equal(["n000005", "n000007", "n000009"], first.Take(3).Select(n => n.Id));
        Assert.Equal(10, first.Count);
        Assert.Equal(1, authority.Lists);
    }

    [Fact(DisplayName = "P15: counting and ordered queries stream through a scope of any size; an ordered query keeps only its page")]
    public async Task CountsHaveNoScanLimit()
    {
        var authority = new Synthetic(10_050);
        using var collection = Collection(authority);

        Assert.Equal(10_050, await collection.CountAsync());
        Assert.Equal(10_050 / 2, await collection.CountAsync(new SyncQuery<Note> { Where = n => n.Title == "even" }));
        var descending = await collection.QueryAsync(new SyncQuery<Note> { Order = (a, b) => string.CompareOrdinal(b.Id, a.Id), Skip = 1, Limit = 3 });
        Assert.Equal(["n010048", "n010047", "n010046"], descending.Select(n => n.Id));
        var tied = await collection.QueryAsync(new SyncQuery<Note> { Order = (a, b) => string.CompareOrdinal(a.Title, b.Title), Limit = 2 });
        Assert.Equal(["n000000", "n000002"], tied.Select(n => n.Id)); // "even" first; ties by id
    }

    [Fact(DisplayName = "P15: a burst of commits raises one change notification, off the committing thread")]
    public async Task BurstsAreCoalesced()
    {
        var authority = new InMemorySyncServer<Note>(NoteJson.ServerOptions());
        using var writer = Collection(authority);
        using var reader = Collection(authority, TimeSpan.FromMilliseconds(200));
        await reader.QueryAsync();
        var notifications = 0;
        using var subscription = reader.Subscribe(() => Interlocked.Increment(ref notifications));

        for (var i = 0; i < 20; i++)
        {
            await writer.SaveAsync(new Note { Id = $"n{i}" });
        }

        var during = Volatile.Read(ref notifications);
        await Task.Delay(1000);

        Assert.Equal(0, during);
        Assert.InRange(Volatile.Read(ref notifications), 1, 2);
    }
}
