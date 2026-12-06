using System.Net;
using System.Security.Cryptography;
using Bsync.Blobs;
using Bsync.Client;
using Bsync.Storage;
using Microsoft.Extensions.Time.Testing;
using Xunit;

namespace Bsync.Tests;

/// <summary>
/// Plan item B4: a finished download no longer keeps its content pinned (so the cache can evict it) unless it was queued
/// to keep offline, and old finished jobs are pruned, so a long-running cache does not fill with pins and job records.
/// </summary>
public sealed class TransferPinReleaseTests : IDisposable
{
    private readonly string _root = Directory.CreateTempSubdirectory("bsync-b4-").FullName;
    private readonly FakeTimeProvider _time = new(DateTimeOffset.Parse("2026-11-25T00:00:00Z", System.Globalization.CultureInfo.InvariantCulture));
    private readonly InMemoryOrchestrationStore _store;

    public TransferPinReleaseTests() => _store = new(_time); // leases are checked against the same clock

    public void Dispose() => Directory.Delete(_root, recursive: true);

    private ManagedBlobCache Cache() =>
        new(new FileBlobCache(Path.Combine(_root, "bytes")), _store, new FileBlobCacheLock(Path.Combine(_root, "locks")), 1 << 20, 1 << 20, _time);

    private sealed class Server(byte[] content) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new ByteArrayContent(content) });
    }

    private BlobTransferManager Manager(ManagedBlobCache cache, byte[] content, TimeSpan? retention = null) =>
        new(_store, cache, new HttpBlobTransfer(new HttpClient(new Server(content)) { BaseAddress = new Uri("https://example.test/") }),
            new BlobTransferManagerOptions { TimeProvider = _time, TerminalJobRetention = retention ?? TimeSpan.FromDays(7) });

    private static (byte[] Content, string Sha256) Content(int seed)
    {
        var bytes = new byte[2048];
        new Random(seed).NextBytes(bytes);
        return (bytes, Convert.ToHexStringLower(SHA256.HashData(bytes)));
    }

    [Fact(DisplayName = "B4: a finished download releases its pin, so the content becomes evictable")]
    public async Task FinishedDownloadIsUnpinned()
    {
        var (content, sha256) = Content(1);
        var cache = Cache();
        var manager = Manager(cache, content);

        await manager.EnqueueAsync(sha256, content.Length, BlobTransferDirection.Download);
        Assert.NotEmpty((await cache.GetEntryAsync(sha256)).Owners); // pinned while transferring
        var drained = await manager.DrainAsync(TimeSpan.FromSeconds(30));
        Assert.True(drained.Completed == 1, drained.ToString());

        var done = (await manager.GetAsync(sha256, BlobTransferDirection.Download))!;
        Assert.True(done.State == BlobTransferState.Complete, done.ToString());
        Assert.Empty((await cache.GetEntryAsync(sha256)).Owners);
        Assert.Equal(content.Length, await cache.SizeAsync(sha256));
    }

    [Fact(DisplayName = "B4: a download queued to keep offline stays pinned after it finished")]
    public async Task KeepOfflineStaysPinned()
    {
        var (content, sha256) = Content(2);
        var cache = Cache();
        var manager = Manager(cache, content);

        await manager.EnqueueAsync(sha256, content.Length, BlobTransferDirection.Download, keepOffline: true);
        await manager.DrainAsync(TimeSpan.FromSeconds(30));

        Assert.Single((await cache.GetEntryAsync(sha256)).Owners);
        Assert.True((await manager.GetAsync(sha256, BlobTransferDirection.Download))!.KeepOffline);
    }

    [Fact(DisplayName = "B4: pin reconciliation does not pin a finished download again")]
    public async Task ReconciliationKeepsFinishedDownloadsUnpinned()
    {
        var (content, sha256) = Content(3);
        var cache = Cache();
        var manager = Manager(cache, content);
        await manager.EnqueueAsync(sha256, content.Length, BlobTransferDirection.Download);
        await manager.DrainAsync(TimeSpan.FromSeconds(30));
        var accounts = new AccountComposition(new InMemoryOrchestrationStore(), new FileAccountResourceLock(Path.Combine(_root, "account")));
        await using var scope = await accounts.OpenMaintenanceAsync(new AccountScope("tests", "b4", "alice"));

        await manager.ReconcilePinsAsync(scope, new MaintenancePageRequest(null, 16, long.MaxValue, false));

        Assert.Empty((await cache.GetEntryAsync(sha256)).Owners);
    }

    [Fact(DisplayName = "B4: finished jobs older than the retention are pruned by a drain; newer ones stay")]
    public async Task OldFinishedJobsArePruned()
    {
        var (old, oldSha) = Content(4);
        var (fresh, freshSha) = Content(5);
        var cache = Cache();
        await Manager(cache, old, TimeSpan.FromDays(1)).EnqueueAsync(oldSha, old.Length, BlobTransferDirection.Download);
        await Manager(cache, old, TimeSpan.FromDays(1)).DrainAsync(TimeSpan.FromSeconds(30));
        _time.Advance(TimeSpan.FromDays(2));
        var manager = Manager(cache, fresh, TimeSpan.FromDays(1));
        await manager.EnqueueAsync(freshSha, fresh.Length, BlobTransferDirection.Download);

        await manager.DrainAsync(TimeSpan.FromSeconds(30));

        Assert.Null(await manager.GetAsync(oldSha, BlobTransferDirection.Download));
        Assert.Equal(BlobTransferState.Complete, (await manager.GetAsync(freshSha, BlobTransferDirection.Download))!.State);
        Assert.Equal(old.Length, await cache.SizeAsync(oldSha)); // pruning a job never deletes content
    }
}
