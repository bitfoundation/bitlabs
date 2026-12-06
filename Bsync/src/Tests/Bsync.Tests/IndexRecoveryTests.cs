using Bsync.Client;
using Bsync.Clocks;
using Bsync.Storage;
using Bsync.Testing;
using Bsync.Tests.Sqlite;
using Bsync.Tests.TestSupport;
using Xunit;

namespace Bsync.Tests;

/// <summary>
/// Plan item P11: without usable stored index keys a walk evaluates the collection once, not once per page, and a store
/// that declares the index rebuilds keys another writer left unusable, at most once a minute.
/// </summary>
public sealed class IndexRecoveryTests : IDisposable
{
    private readonly SqliteTestDatabase _database = new();

    public void Dispose() => _database.Dispose();

    [Fact(DisplayName = "P11: an index walk without stored keys evaluates the collection once, not once per page")]
    public async Task FallbackWalkMaterializesOnce()
    {
        var store = new InterceptingStore<Note>(new InMemoryLocalStore<Note>(NoteJson.Clone)); // declares no index
        await store.UpdateAsync(Enumerable.Range(0, 1000)
            .Select(i => new RecordUpdate<Note>($"n{i:D4}", _ => new SyncRecord<Note>(new Note { Id = $"n{i:D4}", Title = $"t{999 - i:D4}" }, null, false)))
            .ToList());
        await using var session = new SyncSession<Note>(new SyncSessionOptions<Note>
        {
            OpenReplica = (_, _) => Task.FromResult(new LocalReplica<Note>(store, "node")),
            CreateTransport = _ => new ServerRefTransport(InMemorySyncServerRef.Create()),
            Cloner = NoteJson.Clone,
            Interval = TimeSpan.FromHours(1),
        });
        var collection = new LocalSyncCollection<Note>(session, _ => Task.FromResult("a"));
        var byTitle = SyncIndex<Note>.Create("title", n => n.Title);

        var page = await collection.QueryAsync(new SyncQuery<Note> { Index = byTitle.All(), Where = n => n.Id.EndsWith('7'), Limit = 50 });

        Assert.Equal(50, page.Count);
        Assert.Equal("n0997", page[0].Id); // smallest title first
        Assert.Equal(1, store.IndexQueries);
    }

    private static RecordUpdate<ConformanceDocument> Put(string id, string title) =>
        new(id, _ => new SyncRecord<ConformanceDocument>(new ConformanceDocument { Id = id, Title = title, UpdatedAt = new HlcTimestamp(1, 0, "n") }, null, false));

    [Fact(DisplayName = "P11: a store declaring the index rebuilds keys another writer made unusable, at most once a minute")]
    public async Task UnusableKeysAreRebuiltOnDemand()
    {
        var indexed = await _database.OpenConformanceAsync(LocalStoreIndexConformance.Indexes);
        var plain = await _database.OpenConformanceAsync();
        var title = LocalStoreIndexConformance.Title;
        await indexed.UpdateAsync([Put("a", "x")]);
        Assert.True(await indexed.PrepareIndexAsync(title));

        await plain.UpdateAsync([Put("b", "y")]); // cannot keep keys of indexes it does not know: marks them unusable
        var rebuilt = await indexed.PrepareIndexAsync(title);
        var found = await indexed.QueryIndexAsync(title.All(), null, 10);
        await plain.UpdateAsync([Put("c", "z")]);
        var again = await indexed.PrepareIndexAsync(title);

        Assert.True(rebuilt);
        Assert.Equal(["a", "b"], found.Select(d => d.Id).Order(StringComparer.Ordinal));
        Assert.False(again); // rebuilt less than a minute ago: queries fall back instead of rebuilding in turn
        Assert.False(await plain.PrepareIndexAsync(title));
    }
}
