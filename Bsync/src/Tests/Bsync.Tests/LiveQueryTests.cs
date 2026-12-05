using Bsync.Client;
using Bsync.Server;
using Bsync.Storage;
using Bsync.Tests.TestSupport;
using Xunit;

namespace Bsync.Tests;

/// <summary>
/// D5: change notifications carry the changed ids, and a live query re-runs only when a change can affect its results.
/// </summary>
public sealed class LiveQueryTests : IAsyncLifetime
{
    private readonly InMemorySyncServerRef _server = InMemorySyncServerRef.Create();
    private SyncSession<Note> _session = null!;
    private LocalSyncCollection<Note> _notes = null!;

    public Task InitializeAsync()
    {
        _session = new SyncSession<Note>(new SyncSessionOptions<Note>
        {
            OpenReplica = (_, _) => Task.FromResult(new LocalReplica<Note>(new InMemoryLocalStore<Note>(NoteJson.Clone), "node")),
            CreateTransport = _ => new InProcessTransport<Note>(_server.Server),
            Cloner = NoteJson.Clone,
            Interval = TimeSpan.FromHours(1),
        });
        _notes = new LocalSyncCollection<Note>(_session, _ => Task.FromResult("account"));
        return Task.CompletedTask;
    }

    public async Task DisposeAsync() => await _session.DisposeAsync();

    [Fact(DisplayName = "D5: a collection reports the ids of changed documents")]
    public async Task ChangesCarryIds()
    {
        var heard = new System.Collections.Concurrent.ConcurrentQueue<SyncChange>();
        using var subscription = ((ISyncCollection<Note>)_notes).Subscribe(heard.Enqueue);

        await _notes.SaveAsync(new Note { Id = "n1", Title = "x" });

        Assert.Contains(heard, change => change.Ids.Contains("n1"));
    }

    private async Task SyncedAsync()
    {
        for (var attempt = 0; attempt < 500 && _session.Status is not { State: SyncState.Synced, Pending: 0 }; attempt++)
        {
            await Task.Delay(10);
        }

        await Task.Delay(150); // let the live query finish what the sync announced
    }

    [Fact(DisplayName = "D5: a live query re-runs for a change to a shown or newly matching document, and not for an unrelated one")]
    public async Task ReRunsOnlyWhenAffected()
    {
        await _notes.SaveAsync(new Note { Id = "a1", Title = "apple" });
        await using var query = new LiveQuery<Note>(_notes, new SyncQuery<Note> { Where = n => n.Title.StartsWith('a') });
        await query.StartAsync();
        await SyncedAsync();
        Assert.Equal(["a1"], query.Results.Select(n => n.Id));

        var before = query.Runs;
        await _notes.SaveAsync(new Note { Id = "b1", Title = "banana" }); // neither shown nor matching
        await SyncedAsync();
        Assert.Equal(before, query.Runs); // the write and its upload touched nothing the query shows or matches

        await _notes.SaveAsync(new Note { Id = "a2", Title = "apricot" }); // newly matching
        await SyncedAsync();
        Assert.True(query.Runs > before);
        Assert.Equal(["a1", "a2"], query.Results.Select(n => n.Id));

        await _notes.SaveAsync(new Note { Id = "a1", Title = "avocado" }); // shown
        await SyncedAsync();
        Assert.Equal("avocado", query.Results.Single(n => n.Id == "a1").Title);

        await _notes.DeleteAsync("a2"); // shown, now gone
        await SyncedAsync();
        Assert.Equal(["a1"], query.Results.Select(n => n.Id));
    }
}
