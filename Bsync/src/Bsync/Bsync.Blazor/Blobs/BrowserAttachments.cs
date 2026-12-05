using Bsync.Blazor.IndexedDb;
using Bsync.Blobs;
using Bsync.Client;
using Microsoft.JSInterop;

namespace Bsync.Blazor.Blobs;

/// <summary>Opens <see cref="Attachments"/> in the browser (D7): bytes, metadata and locks in the account's IndexedDB.</summary>
public static class BrowserAttachments
{
    /// <summary>
    /// Opens the attachments of <paramref name="account"/>: verified bytes in <c>bsync-blobs-{account}</c>, cache entries and
    /// transfer jobs in the account's orchestration store, coordinated across tabs. <paramref name="http"/> calls the
    /// server's blob routes with the user's credentials. Dispose it when the user signs out.
    /// </summary>
    public static async Task<Attachments> OpenAsync(IJSRuntime js, AccountScope account, HttpClient http, AttachmentOptions? options = null, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(js);
        ArgumentNullException.ThrowIfNull(account);
        ArgumentNullException.ThrowIfNull(http);
        var bytes = await BrowserBlobStore.OpenAsync(js, $"bsync-blobs-{account.StorageKey}", cancellationToken).ConfigureAwait(false);
        var metadata = await IndexedDbOrchestrationStore.OpenAsync(js, account, cancellationToken).ConfigureAwait(false);
        var locks = await BrowserBlobCacheLock.OpenAsync(js, account, cancellationToken).ConfigureAwait(false);
        return await Attachments.CreateAsync(bytes, metadata, locks, http, options, new Owned(metadata, locks), cancellationToken).ConfigureAwait(false);
    }

    private sealed class Owned(IndexedDbOrchestrationStore metadata, BrowserBlobCacheLock locks) : IAsyncDisposable
    {
        public async ValueTask DisposeAsync()
        {
            await metadata.DisposeAsync().ConfigureAwait(false);
            await locks.DisposeAsync().ConfigureAwait(false);
        }
    }
}
