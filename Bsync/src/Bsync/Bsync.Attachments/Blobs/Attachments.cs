using System.Collections.Concurrent;
using Bsync.Client;
using Bsync.Storage;

namespace Bsync.Blobs;

/// <summary>Limits and budgets of <see cref="Attachments"/> (D7).</summary>
public sealed class AttachmentOptions
{
    /// <summary>Cache size above which unpinned content is evicted, least recently used first. Default 128 MiB.</summary>
    public long SoftBudgetBytes { get; init; } = 128L * 1024 * 1024;

    /// <summary>Cache size that is never exceeded; an import or download beyond it fails. Default 256 MiB.</summary>
    public long HardBudgetBytes { get; init; } = 256L * 1024 * 1024;

    /// <summary>The largest file imported from a stream that cannot seek (it is staged in memory). Default 50 MiB.</summary>
    public long MaxUnseekableImportBytes { get; init; } = 50L * 1024 * 1024;

    /// <summary>How long <see cref="Attachments.EnsureUploadedAsync"/> works before the document waits for the next sync. Default 20 seconds.</summary>
    public TimeSpan UploadBudget { get; init; } = TimeSpan.FromSeconds(20);

    /// <summary>How long <see cref="Attachments.EnsureLocalAsync"/> works before it gives up (the download resumes later). Default two minutes.</summary>
    public TimeSpan DownloadBudget { get; init; } = TimeSpan.FromMinutes(2);

    /// <summary>Transfer options (chunk sizes, download tickets).</summary>
    public HttpBlobTransferOptions? Transfer { get; init; }

    /// <summary>Durable job options (attempt budgets, retry delays, retention).</summary>
    public BlobTransferManagerOptions? Jobs { get; init; }
}

/// <summary>
/// Files beside documents, in one object (D7): verified content-addressed storage with a size budget, durable and
/// resumable uploads and downloads, and pins that keep a file this device added until the server accepted the document
/// that names it. Replaces wiring <see cref="ManagedBlobCache"/>, <see cref="BlobTransferManager"/>,
/// <see cref="HttpBlobTransfer"/>, an orchestration store and a cache lock by hand.
/// </summary>
/// <remarks>
/// A typical document flow: <see cref="ImportAsync"/> the file and save the returned <see cref="BlobReference"/> in the
/// document; pass <see cref="ReadyToPush{TDocument}"/> as <c>SyncOptions.ReadyToPush</c>, so a document is pushed only
/// once the server holds its files; after the server accepted it, <see cref="ReleaseAcceptedAsync"/> lets the cache
/// evict the files under pressure. Elsewhere, <see cref="EnsureLocalAsync"/> downloads a file and
/// <see cref="OpenAsync(BlobReference, CancellationToken)"/> reads it. Call <see cref="RunMaintenanceAsync"/> now and then (for example after each sync).
/// </remarks>
public sealed class Attachments : IAsyncDisposable
{
    private const string OwnerPrefix = "attachment/";

    private readonly ConcurrentDictionary<string, bool> _onServer = new(StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, bool> _credentialChecks = new(StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, bool> _released = new(StringComparer.Ordinal);
    private readonly AttachmentOptions _options;
    private readonly IAsyncDisposable? _owned;

    /// <summary>Creates the facade over existing pieces; prefer <see cref="CreateAsync"/>, which also reconciles the cache.</summary>
    /// <param name="bytes">Where verified bytes live (a <see cref="FileBlobCache"/>, a browser blob store).</param>
    /// <param name="metadata">Durable metadata for cache entries and transfer jobs (the account's orchestration store).</param>
    /// <param name="locks">Coordinates processes or tabs sharing <paramref name="bytes"/>.</param>
    /// <param name="http">A client of the server's blob routes (<c>MapSyncBlobs</c>), with credentials.</param>
    /// <param name="options">Budgets and limits.</param>
    /// <param name="owned">Disposed with this object (for example the metadata store and locks an opener created).</param>
    public Attachments(IBlobCache bytes, IOrchestrationStore metadata, IBlobCacheLock locks, HttpClient http, AttachmentOptions? options = null, IAsyncDisposable? owned = null)
    {
        ArgumentNullException.ThrowIfNull(bytes);
        ArgumentNullException.ThrowIfNull(metadata);
        ArgumentNullException.ThrowIfNull(locks);
        ArgumentNullException.ThrowIfNull(http);
        _options = options ?? new AttachmentOptions();
        _owned = owned;
        Cache = new ManagedBlobCache(bytes, metadata, locks, _options.SoftBudgetBytes, _options.HardBudgetBytes);
        Transfer = new HttpBlobTransfer(http, _options.Transfer ?? new HttpBlobTransferOptions());
        Jobs = new BlobTransferManager(metadata, Cache, Transfer, _options.Jobs);
        Jobs.Changed += () => Changed?.Invoke();
    }

    /// <summary>Creates the facade and reconciles the cache with what is stored (after a crash or another process).</summary>
    public static async Task<Attachments> CreateAsync(IBlobCache bytes, IOrchestrationStore metadata, IBlobCacheLock locks, HttpClient http, AttachmentOptions? options = null, IAsyncDisposable? owned = null, CancellationToken cancellationToken = default)
    {
        var attachments = new Attachments(bytes, metadata, locks, http, options, owned);
        await attachments.Cache.ReconcileAsync(cancellationToken).ConfigureAwait(false);
        return attachments;
    }

    /// <summary>Raised when a transfer job changes state. May run on any thread.</summary>
    public event Action? Changed;

    /// <summary>The managed cache, for budgets, pins and inventory beyond this facade.</summary>
    public ManagedBlobCache Cache { get; }

    /// <summary>The durable transfer jobs, for progress and states.</summary>
    public BlobTransferManager Jobs { get; }

    /// <summary>The HTTP transfer (progress events).</summary>
    public HttpBlobTransfer Transfer { get; }

    /// <summary>
    /// Stores a file on this device, verified and pinned until the server accepted the document that names it, and
    /// returns the reference to save in the document. A stream that cannot seek is staged in memory up to
    /// <see cref="AttachmentOptions.MaxUnseekableImportBytes"/>.
    /// </summary>
    public async Task<BlobReference> ImportAsync(Stream content, string fileName, string contentType, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(content);
        var id = Guid.CreateVersion7().ToString();
        Stream input = content;
        MemoryStream? staged = null;
        if (!content.CanSeek)
        {
            staged = new MemoryStream();
            var buffer = new byte[81920];
            int count;
            while ((count = await content.ReadAsync(buffer, cancellationToken).ConfigureAwait(false)) != 0)
            {
                if (staged.Length + count > _options.MaxUnseekableImportBytes)
                {
                    await staged.DisposeAsync().ConfigureAwait(false);
                    throw new IOException($"The file is larger than {_options.MaxUnseekableImportBytes} bytes; import it from a seekable stream.");
                }

                await staged.WriteAsync(buffer.AsMemory(0, count), cancellationToken).ConfigureAwait(false);
            }

            staged.Position = 0;
            input = staged;
        }

        try
        {
            var (sha256, size) = await Cache.ImportPinnedAsync(input, OwnerPrefix + id, cancellationToken).ConfigureAwait(false);
            return new BlobReference(id, sha256, size, contentType, fileName);
        }
        finally
        {
            if (staged is not null)
            {
                await staged.DisposeAsync().ConfigureAwait(false);
            }
        }
    }

    /// <summary>Whether the verified file is on this device.</summary>
    public async Task<bool> IsLocalAsync(BlobReference attachment, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(attachment);
        return await Cache.SizeAsync(attachment.Sha256, cancellationToken).ConfigureAwait(false) == attachment.Size;
    }

    /// <summary>Opens the verified file, or returns <see langword="null"/> when it is not on this device.</summary>
    public Task<Stream?> OpenAsync(BlobReference attachment, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(attachment);
        return Cache.OpenReadAsync(attachment.Sha256, cancellationToken);
    }

    /// <summary>
    /// Downloads the file unless it is already here, continuing an interrupted download, within
    /// <see cref="AttachmentOptions.DownloadBudget"/>. Throws <see cref="IOException"/> when it did not finish; the
    /// durable job and the partial bytes stay, so a later call continues.
    /// </summary>
    public async Task EnsureLocalAsync(BlobReference attachment, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(attachment);
        if (await IsLocalAsync(attachment, cancellationToken).ConfigureAwait(false))
        {
            return;
        }

        var job = await Jobs.EnqueueAsync(attachment.Sha256, attachment.Size, BlobTransferDirection.Download, cancellationToken: cancellationToken).ConfigureAwait(false);

        // An explicit request retries a failed or unavailable download; a worker already running keeps ownership.
        if (job.State != BlobTransferState.Running)
        {
            await Jobs.SetStateAsync(attachment.Sha256, BlobTransferDirection.Download, BlobTransferState.Queued, cancellationToken).ConfigureAwait(false);
        }

        await Jobs.DrainAsync(_options.DownloadBudget, cancellationToken).ConfigureAwait(false);
        if ((await Jobs.GetAsync(attachment.Sha256, BlobTransferDirection.Download, cancellationToken).ConfigureAwait(false))?.State != BlobTransferState.Complete)
        {
            throw new IOException("The download did not finish; its durable job and partial content are kept for the next attempt.");
        }

        _onServer[attachment.Sha256] = true; // it came from the server
    }

    /// <summary>
    /// Uploads the files among <paramref name="attachments"/> that this device holds and the server may not, within
    /// <see cref="AttachmentOptions.UploadBudget"/>, and returns whether all of them are on the server. Offline, or on a
    /// transfer failure, it returns <see langword="false"/> and the next call continues.
    /// </summary>
    public async ValueTask<bool> EnsureUploadedAsync(IEnumerable<BlobReference> attachments, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(attachments);
        var prerequisites = new List<BlobReference>();
        foreach (var attachment in attachments)
        {
            if (_onServer.ContainsKey(attachment.Sha256) || await Cache.SizeAsync(attachment.Sha256, cancellationToken).ConfigureAwait(false) is null)
            {
                continue; // known to be on the server, or not on this device (it came from the server)
            }

            prerequisites.Add(attachment);

            // An upload waiting for credentials is resumed once per file and lifetime of this object, so a token that
            // expires again cannot start a retry loop.
            if (_credentialChecks.TryAdd(attachment.Sha256, true))
            {
                try
                {
                    await Jobs.ResumeCredentialWaitAsync(attachment.Sha256, BlobTransferDirection.Upload, cancellationToken).ConfigureAwait(false);
                }
                catch
                {
                    _credentialChecks.TryRemove(attachment.Sha256, out _);
                    throw;
                }
            }
        }

        var uploaded = await Jobs.EnsureUploadsAsync(prerequisites, _options.UploadBudget, cancellationToken).ConfigureAwait(false);
        if (uploaded)
        {
            foreach (var attachment in prerequisites)
            {
                _onServer[attachment.Sha256] = true;
            }
        }

        return uploaded;
    }

    /// <summary>
    /// A <c>SyncOptions.ReadyToPush</c> gate: a document is pushed only once the server holds every file it names, so other
    /// devices never see a document whose file cannot be downloaded. Deleted documents are always ready.
    /// </summary>
    public Func<TDocument, CancellationToken, ValueTask<bool>> ReadyToPush<TDocument>(Func<TDocument, IEnumerable<BlobReference>> attachments)
        where TDocument : class, ISyncEntity
    {
        ArgumentNullException.ThrowIfNull(attachments);
        return (document, cancellationToken) => document.Deleted ? ValueTask.FromResult(true) : EnsureUploadedAsync(attachments(document), cancellationToken);
    }

    /// <summary>
    /// Releases this device's pins on <paramref name="attachments"/> (B4): the files may then leave the cache under
    /// capacity pressure and be downloaded again on demand. Only files this device imported are pinned.
    /// </summary>
    public async Task ReleaseAsync(IEnumerable<BlobReference> attachments, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(attachments);
        foreach (var attachment in attachments)
        {
            var owner = OwnerPrefix + attachment.Id;
            if (_released.ContainsKey(owner))
            {
                continue;
            }

            if ((await Cache.GetEntryAsync(attachment.Sha256, cancellationToken).ConfigureAwait(false)).Owners.Contains(owner, StringComparer.Ordinal))
            {
                await Cache.UnpinAsync(attachment.Sha256, owner, cancellationToken).ConfigureAwait(false);
            }

            _released[owner] = true;
        }
    }

    /// <summary>
    /// Releases the pins of a document's files once the server accepted it (<paramref name="status"/> is
    /// <see cref="SyncItemState.Synced"/>), as the collection's <c>GetItemStatusAsync</c> reports; otherwise nothing.
    /// </summary>
    public Task ReleaseAcceptedAsync(IEnumerable<BlobReference> attachments, SyncItemStatus? status, CancellationToken cancellationToken = default) =>
        status?.State == SyncItemState.Synced ? ReleaseAsync(attachments, cancellationToken) : Task.CompletedTask;

    /// <summary>
    /// Bounded upkeep: reconciles the cache, resumes uploads that waited for credentials, runs queued transfers for up
    /// to <paramref name="budget"/>, and forgets finished jobs whose content was released.
    /// </summary>
    public async Task<BlobDrainResult> RunMaintenanceAsync(TimeSpan budget, CancellationToken cancellationToken = default)
    {
        await Cache.ReconcileAsync(cancellationToken).ConfigureAwait(false);
        await Jobs.ResumeCredentialWaitsAsync(cancellationToken: cancellationToken).ConfigureAwait(false);
        var drained = await Jobs.DrainAsync(budget, cancellationToken).ConfigureAwait(false);
        await Jobs.ReconcileReleasedAsync(cancellationToken: cancellationToken).ConfigureAwait(false);
        return drained;
    }

    /// <summary>Forgets what this object learned (call after the signed-in user changes credentials).</summary>
    public void ResetCredentials() => _credentialChecks.Clear();

    /// <inheritdoc />
    public ValueTask DisposeAsync() => _owned?.DisposeAsync() ?? ValueTask.CompletedTask;
}
