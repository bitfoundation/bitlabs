using Bsync.Clocks;
using Bsync.Storage;
using Bsync.Testing;
using Xunit;

namespace Bsync.Tests.Sqlite;

/// <summary>
/// Plan item P13: a pending payload or observed document equal to the current one is stored in full but read and bound
/// once; documents a pure transform keeps are written back with the text they were read from.
/// </summary>
public sealed class SqlitePushPathTests : IDisposable
{
    private readonly SqliteTestDatabase _database = new();

    public void Dispose() => _database.Dispose();

    private static ConformanceDocument Document(string title) => new() { Id = "d1", Title = title, UpdatedAt = new HlcTimestamp(5, 0, "n") };

    [Fact(DisplayName = "P13: payload and observed documents equal to the current one round-trip, also through a second store")]
    public async Task EqualDocumentsRoundTrip()
    {
        var store = await _database.OpenConformanceAsync();
        var record = new SyncRecord<ConformanceDocument>(Document("same"), Document("base"), IsDirty: true)
        {
            LocalRevision = 1,
            Pending = new PendingOperation<ConformanceDocument>("op", 1, 3, Document("same")),
            Observed = Document("same"),
            ObservedVersion = 3,
        };

        await store.UpdateAsync([new RecordUpdate<ConformanceDocument>("d1", _ => record)]);
        var read = (await (await _database.OpenConformanceAsync()).GetAsync("d1"))!;

        Assert.Equal(("same", "base", "same", "same"), (read.Current.Title, read.Base!.Title, read.Pending!.Payload.Title, read.Observed!.Title));
        Assert.Same(read.Current, read.Pending.Payload); // one copy per distinct text (D9)
    }

    [Fact(DisplayName = "P13: a pure transform that keeps documents and changes metadata writes them back unchanged")]
    public async Task PureTransformKeepsDocuments()
    {
        var store = await _database.OpenConformanceAsync();
        await store.UpdateAsync([new RecordUpdate<ConformanceDocument>("d1", _ =>
            new SyncRecord<ConformanceDocument>(Document("current"), Document("base"), IsDirty: true) { LocalRevision = 1 })]);

        var results = await store.UpdateAsync([new RecordUpdate<ConformanceDocument>("d1", existing => existing! with
        {
            Pending = new PendingOperation<ConformanceDocument>("op", existing.LocalRevision, null, existing.Current),
        })
        {
            Pure = true,
            ResultUnused = true,
        }]);
        var read = (await store.GetAsync("d1"))!;

        Assert.True(results[0].Changed);
        Assert.Null(results[0].Record);
        Assert.Equal(("current", "base", "current"), (read.Current.Title, read.Base!.Title, read.Pending!.Payload.Title));
    }
}
