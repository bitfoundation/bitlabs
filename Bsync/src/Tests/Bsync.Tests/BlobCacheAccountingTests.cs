using System.Security.Cryptography;
using System.Text.Json;
using Bsync.Blobs;
using Bsync.Client;
using Bsync.Storage;
using Microsoft.Extensions.Time.Testing;
using Xunit;

namespace Bsync.Tests;

/// <summary>
/// Plan item B2: a managed cache reserves capacity from a running total and evicts through an LRU index instead of
/// measuring every entry on every write, and the v1 encrypted cache answers sizes without decrypting.
/// </summary>
public sealed class BlobCacheAccountingTests : IDisposable
{
    private readonly string _root = Directory.CreateTempSubdirectory("bsync-b2-").FullName;
    private readonly FakeTimeProvider _time = new(DateTimeOffset.Parse("2026-11-25T00:00:00Z", System.Globalization.CultureInfo.InvariantCulture));
    private readonly InMemoryOrchestrationStore _store = new();

    public void Dispose() => Directory.Delete(_root, recursive: true);

    /// <summary>Counts how often the managed cache measures stored content.</summary>
    private sealed class Counting(FileBlobCache inner) : IBlobCache, IBlobCacheInventory, IPlainBlobCache
    {
        public int Sizes;
        public int Inventories;

        public Task<long?> SizeAsync(string sha256, CancellationToken cancellationToken = default)
        {
            Interlocked.Increment(ref Sizes);
            return inner.SizeAsync(sha256, cancellationToken);
        }

        public Task<long> PartialLengthAsync(string sha256, CancellationToken cancellationToken = default) => inner.PartialLengthAsync(sha256, cancellationToken);

        public Task AppendPartialAsync(string sha256, ReadOnlyMemory<byte> bytes, CancellationToken cancellationToken = default) => inner.AppendPartialAsync(sha256, bytes, cancellationToken);

        public Task<bool> CompletePartialAsync(string sha256, CancellationToken cancellationToken = default) => inner.CompletePartialAsync(sha256, cancellationToken);

        public Task DiscardPartialAsync(string sha256, CancellationToken cancellationToken = default) => inner.DiscardPartialAsync(sha256, cancellationToken);

        public Task<Stream?> OpenReadAsync(string sha256, CancellationToken cancellationToken = default) => inner.OpenReadAsync(sha256, cancellationToken);

        public Task<(string Sha256, long Size)> ImportAsync(Stream content, CancellationToken cancellationToken = default) => inner.ImportAsync(content, cancellationToken);

        public Task DeleteAsync(string sha256, CancellationToken cancellationToken = default) => inner.DeleteAsync(sha256, cancellationToken);

        public Task<IReadOnlyList<string>> ListAsync(CancellationToken cancellationToken = default) => inner.ListAsync(cancellationToken);

        public Task<long> GetStoredBytesAsync(CancellationToken cancellationToken = default)
        {
            Interlocked.Increment(ref Inventories);
            return inner.GetStoredBytesAsync(cancellationToken);
        }
    }

    private ManagedBlobCache Cache(IBlobCache inner, long budget) =>
        new(inner, _store, new FileBlobCacheLock(Path.Combine(_root, "locks")), budget, budget, _time);

    private static MemoryStream Bytes(int seed, int count = 4)
    {
        var bytes = new byte[count];
        new Random(seed).NextBytes(bytes);
        return new MemoryStream(bytes);
    }

    private async Task<BlobCacheSummary> Summary() =>
        JsonSerializer.Deserialize((await _store.ReadAsync("cache-index/summary"))!.Payload, CacheJson.Default.BlobCacheSummary)!;

    private async Task<long> RecordedBytes()
    {
        long total = 0;
        foreach (var record in await _store.ReadPageAsync("cache/", null, 1000))
        {
            total += JsonSerializer.Deserialize(record.Payload, CacheJson.Default.BlobCacheEntry)!.Bytes;
        }

        return total;
    }

    [Fact(DisplayName = "B2: a write measures neither every entry nor the whole directory")]
    public async Task WriteCostDoesNotGrowWithTheCache()
    {
        var inner = new Counting(new FileBlobCache(Path.Combine(_root, "bytes")));
        var cache = Cache(inner, 1024 * 1024);
        for (var i = 0; i < 40; i++)
        {
            await cache.ImportAsync(Bytes(i));
        }

        (inner.Sizes, inner.Inventories) = (0, 0);
        await cache.ImportAsync(Bytes(1000));

        Assert.Equal(0, inner.Inventories);
        Assert.InRange(inner.Sizes, 1, 8);
        Assert.Equal(await RecordedBytes(), (await Summary()).Bytes);
    }

    [Fact(DisplayName = "B2: eviction through the index removes the least recently used unpinned content first")]
    public async Task IndexEvictsLeastRecentlyUsed()
    {
        var cache = Cache(new FileBlobCache(Path.Combine(_root, "bytes")), 12);
        var blobs = new List<string>();
        for (var i = 0; i < 3; i++)
        {
            blobs.Add((await cache.ImportAsync(Bytes(i))).Sha256);
            _time.Advance(TimeSpan.FromSeconds(1));
        }

        await cache.PinAsync(blobs[0], "app/keep");
        var added = await cache.ImportAsync(Bytes(10));

        Assert.NotNull(await cache.SizeAsync(blobs[0])); // Pinned, although oldest.
        Assert.Null(await cache.SizeAsync(blobs[1])); // Oldest unpinned.
        Assert.NotNull(await cache.SizeAsync(blobs[2]));
        Assert.NotNull(await cache.SizeAsync(added.Sha256));
        Assert.Equal(await RecordedBytes(), (await Summary()).Bytes);
        Assert.Equal(2, (await _store.ReadPageAsync("cache-index/lru/", null, 1000)).Count);
    }

    [Fact(DisplayName = "B2: bytes outside any entry are measured again once the measurement interval passes")]
    public async Task StaleMeasurementIsRefreshed()
    {
        var cache = Cache(new FileBlobCache(Path.Combine(_root, "bytes")), 16);
        var first = await cache.ImportAsync(Bytes(1));
        var staging = Path.Combine(_root, "bytes", "partial", "import-" + Guid.NewGuid().ToString("N"));
        await File.WriteAllBytesAsync(staging, new byte[10]);

        _time.Advance(cache.MeasurementInterval);
        var second = await cache.ImportAsync(Bytes(2));

        Assert.Null(await cache.SizeAsync(first.Sha256)); // 4 + 10 staged + 4 exceeds 16: the older entry goes.
        Assert.NotNull(await cache.SizeAsync(second.Sha256));
        Assert.Equal(10, (await Summary()).Unaccounted);
    }

    [Fact(DisplayName = "B2: reconciliation rebuilds a lost index and total")]
    public async Task ReconcileRebuildsIndexAndTotal()
    {
        var cache = Cache(new FileBlobCache(Path.Combine(_root, "bytes")), 1024);
        for (var i = 0; i < 5; i++)
        {
            await cache.ImportAsync(Bytes(i));
        }

        var index = await _store.ReadPageAsync("cache-index/", null, 1000);
        Assert.True(await _store.TryWriteAsync(index.Select(r => new OrchestrationMutation(r.Key, r.Revision, null)).ToList()));

        await cache.ReconcileAsync();

        Assert.Equal(20, (await Summary()).Bytes);
        Assert.Equal(5, (await _store.ReadPageAsync("cache-index/lru/", null, 1000)).Count);
    }

    private sealed class Keys : ILocalKeyProvider
    {
        public bool Locked;

        public ValueTask<LocalKeyAccess> AcquireAsync(LocalKeyReference reference, CancellationToken cancellationToken = default) =>
            ValueTask.FromResult(Locked ? LocalKeyAccess.Locked(reference) : LocalKeyAccess.Available(reference, Enumerable.Repeat((byte)7, 32).ToArray()));
    }

    private sealed class CountingEncryption : BlobEncryption
    {
        private readonly PlatformBlobEncryption _inner = new();
        public int Opens;

        public override ValueTask<byte[]> SealAsync(ReadOnlyMemory<byte> key, ReadOnlyMemory<byte> plaintext, ReadOnlyMemory<byte> associatedData, CancellationToken cancellationToken = default) =>
            _inner.SealAsync(key, plaintext, associatedData, cancellationToken);

        public override ValueTask<byte[]> OpenAsync(ReadOnlyMemory<byte> key, ReadOnlyMemory<byte> envelope, ReadOnlyMemory<byte> associatedData, CancellationToken cancellationToken = default)
        {
            Interlocked.Increment(ref Opens);
            return _inner.OpenAsync(key, envelope, associatedData, cancellationToken);
        }
    }

    [Fact(DisplayName = "B2: the v1 encrypted cache answers sizes without decrypting, and still refuses with a locked key")]
    public async Task EncryptedSizesDoNotDecrypt()
    {
        var keys = new Keys();
        var encryption = new CountingEncryption();
        var cache = new EncryptedBlobCache(new FileBlobCache(Path.Combine(_root, "ciphertext")), _store, new FileBlobCacheLock(Path.Combine(_root, "locks")),
            keys, new(new AccountScope("tests", "local", "account"), "blobs", 1), encryption);
        var content = RandomNumberGenerator.GetBytes(1000);
        var blob = await cache.ImportAsync(new MemoryStream(content));
        await cache.AppendPartialAsync(blob.Sha256, content.AsMemory(0, 10));
        encryption.Opens = 0;

        Assert.Equal(1000, await cache.SizeAsync(blob.Sha256));
        Assert.Equal(10, await cache.PartialLengthAsync(blob.Sha256));
        Assert.Equal(0, encryption.Opens);

        keys.Locked = true;
        await Assert.ThrowsAsync<ReplicaKeyUnavailableException>(() => cache.SizeAsync(blob.Sha256));
    }
}
