using Bsync.Blobs;
using Bsync.Client;

namespace Bsync.Storage.Sqlite;

/// <summary>Opens <see cref="Attachments"/> on a native host (D7): files on disk, metadata in SQLite.</summary>
public static class SqliteAttachments
{
    /// <summary>
    /// Opens the attachments of <paramref name="account"/> under <paramref name="directory"/>: verified bytes in
    /// <c>{directory}/blobs</c>, cache entries and transfer jobs in <c>{directory}/attachments.db</c>, a lock directory
    /// shared by the processes of the account. <paramref name="http"/> calls the server's blob routes with the user's
    /// credentials. Use one directory per account.
    /// </summary>
    public static async Task<Attachments> OpenAsync(string directory, AccountScope account, HttpClient http, AttachmentOptions? options = null, CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrEmpty(directory);
        ArgumentNullException.ThrowIfNull(account);
        ArgumentNullException.ThrowIfNull(http);
        Directory.CreateDirectory(directory);
        var metadata = await SqliteOrchestrationStore.OpenAsync(Path.Combine(directory, "attachments.db"), account, cancellationToken: cancellationToken).ConfigureAwait(false);
        return await Attachments.CreateAsync(
            new FileBlobCache(Path.Combine(directory, "blobs")),
            metadata,
            new FileBlobCacheLock(Path.Combine(directory, "locks")),
            http,
            options,
            metadata as IAsyncDisposable,
            cancellationToken).ConfigureAwait(false);
    }
}
