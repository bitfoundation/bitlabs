using System.Collections.Concurrent;
using Bsync.Blobs;
using Bsync.Client;
using Bsync.Server;
using Bsync.Server.AspNetCore;
using Bsync.Server.AspNetCore.Blobs;
using Bsync.Storage;
using Bsync.Tests.TestSupport;
using Microsoft.AspNetCore.Authentication;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.TestHost;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Bsync.Tests.Http;

/// <summary>
/// D7: the attachments facade imports and pins a file, holds a document back until the server has its files, downloads
/// them on another device, and releases the pins once the document is accepted.
/// </summary>
[Collection("Blob metric isolation")]
public sealed class AttachmentsFacadeTests : IAsyncLifetime
{
    private readonly string _root = Path.Combine(Path.GetTempPath(), "bsync-attachments-" + Guid.NewGuid().ToString("N"));
    private WebApplication _app = null!;

    private sealed class Access : IBlobAccess
    {
        private readonly ConcurrentDictionary<(string Scope, string Sha256), bool> _held = new();

        public Task<bool> HoldsAsync(SyncCallContext caller, string sha256, CancellationToken cancellationToken = default) =>
            Task.FromResult(_held.ContainsKey((caller.Scope, sha256)));

        public Task RecordAsync(SyncCallContext caller, string sha256, long size, CancellationToken cancellationToken = default)
        {
            _held[(caller.Scope, sha256)] = true;
            return Task.CompletedTask;
        }

        public Task<bool> CanReadAsync(SyncCallContext caller, string sha256, CancellationToken cancellationToken = default) =>
            Task.FromResult(_held.ContainsKey((caller.Scope, sha256)));
    }

    public async Task InitializeAsync()
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseTestServer();
        builder.Logging.ClearProviders();
        builder.Services.AddAuthentication(TestAuthHandler.SchemeName).AddScheme<AuthenticationSchemeOptions, TestAuthHandler>(TestAuthHandler.SchemeName, null);
        builder.Services.AddAuthorization();
        _app = builder.Build();
        _app.UseAuthentication();
        _app.UseAuthorization();
        _app.MapSyncBlobs(
                new FileSystemBlobStore(Path.Combine(_root, "server")),
                new Access(),
                new SyncEndpointOptions { SupportedSchemas = new HashSet<string>(["blobs-v1"]), ResolveScope = http => http.User.FindFirst("tenant")?.Value })
            .RequireAuthorization();
        await _app.StartAsync();
    }

    public async Task DisposeAsync()
    {
        await _app.DisposeAsync();
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
    }

    private async Task<Attachments> DeviceAsync(string name)
    {
        var client = _app.GetTestServer().CreateClient();
        client.DefaultRequestHeaders.Add(TestAuthHandler.UserHeader, "user");
        client.DefaultRequestHeaders.Add(TestAuthHandler.TenantHeader, "team");
        var directory = Path.Combine(_root, name);
        return await Attachments.CreateAsync(
            new FileBlobCache(Path.Combine(directory, "bytes")),
            new InMemoryOrchestrationStore(),
            new FileBlobCacheLock(Path.Combine(directory, "locks")),
            client,
            new AttachmentOptions { Transfer = new HttpBlobTransferOptions { DirectUploads = false } });
    }

    [Fact(DisplayName = "D7 F1 B4: import pins, ReadyToPush waits for the upload, another device downloads, acceptance releases the pin")]
    public async Task FileTravelsWithItsDocument()
    {
        await using var phone = await DeviceAsync("phone");
        await using var laptop = await DeviceAsync("laptop");
        var content = Enumerable.Range(0, 100_000).Select(i => (byte)(i % 251)).ToArray();

        // An unseekable stream, as a browser file is.
        var reference = await phone.ImportAsync(new UnseekableStream(content), "photo.jpg", "image/jpeg");
        var entry = await phone.Cache.GetEntryAsync(reference.Sha256);
        var ready = phone.ReadyToPush<Note>(_ => [reference]);
        var pushable = await ready(new Note { Id = "n1" }, CancellationToken.None);

        await laptop.EnsureLocalAsync(reference);
        await using (var read = (await laptop.OpenAsync(reference))!)
        {
            using var copy = new MemoryStream();
            await read.CopyToAsync(copy);
            Assert.Equal(content, copy.ToArray());
        }

        await phone.ReleaseAcceptedAsync([reference], new SyncItemStatus(SyncItemState.Pending));
        var stillPinned = (await phone.Cache.GetEntryAsync(reference.Sha256)).Owners;
        await phone.ReleaseAcceptedAsync([reference], new SyncItemStatus(SyncItemState.Synced));
        var released = (await phone.Cache.GetEntryAsync(reference.Sha256)).Owners;
        var maintenance = await phone.RunMaintenanceAsync(TimeSpan.FromSeconds(5));

        Assert.Equal((100_000L, "photo.jpg"), (reference.Size, reference.FileName));
        Assert.Contains("attachment/" + reference.Id, entry.Owners);
        Assert.True(pushable);
        Assert.True(await laptop.IsLocalAsync(reference));
        Assert.Contains("attachment/" + reference.Id, stillPinned); // not accepted yet
        Assert.DoesNotContain("attachment/" + reference.Id, released);
        Assert.False(maintenance.HasRemainingWork);
    }

    [Fact(DisplayName = "D7: a deleted document is ready without uploads, and an oversized unseekable import is refused")]
    public async Task EdgeCases()
    {
        await using var device = await DeviceAsync("device");
        var ready = device.ReadyToPush<Note>(_ => throw new InvalidOperationException("not asked for a deleted document"));

        Assert.True(await ready(new Note { Id = "gone", Deleted = true }, CancellationToken.None));
        await using var small = await Attachments.CreateAsync(
            new FileBlobCache(Path.Combine(_root, "small", "bytes")), new InMemoryOrchestrationStore(), new FileBlobCacheLock(Path.Combine(_root, "small", "locks")),
            _app.GetTestServer().CreateClient(), new AttachmentOptions { MaxUnseekableImportBytes = 10 });
        await Assert.ThrowsAsync<IOException>(() => small.ImportAsync(new UnseekableStream(new byte[11]), "big", "application/octet-stream"));
    }

    private sealed class UnseekableStream(byte[] content) : MemoryStream(content)
    {
        public override bool CanSeek => false;
    }
}
