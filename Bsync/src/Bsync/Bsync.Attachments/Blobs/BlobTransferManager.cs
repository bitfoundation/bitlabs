using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using Bsync.Client;
using Bsync.Storage;

namespace Bsync.Blobs;

/// <summary>Direction of durable blob work.</summary>
public enum BlobTransferDirection
{
    /// <summary>Device to authority.</summary>
    Upload,
    /// <summary>Authority to device.</summary>
    Download,
}

/// <summary>Persisted transfer state, independent of document replication status.</summary>
public enum BlobTransferState
{
    /// <summary>Eligible for execution.</summary>
    Queued,
    /// <summary>Owned by a worker; recovered by the next owner after interruption.</summary>
    Running,
    /// <summary>Retry after connectivity/backoff allows.</summary>
    WaitingForConnectivity,
    /// <summary>Host must restore credentials and resume the job.</summary>
    WaitingForCredentials,
    /// <summary>Explicitly paused.</summary>
    Paused,
    /// <summary>Requires explicit retry or repair.</summary>
    Failed,
    /// <summary>Verified local download or authority-confirmed upload.</summary>
    Complete,
    /// <summary>Explicitly canceled; an already committed remote upload cannot be recalled.</summary>
    Canceled,
}

/// <summary>Durable transfer record, schema 1. It contains no credentials, file paths or presigned URLs.</summary>
/// <param name="SchemaVersion">Payload schema.</param>
/// <param name="Sha256">Content identity.</param>
/// <param name="Size">Expected verified length.</param>
/// <param name="Direction">Upload or download.</param>
/// <param name="State">Persisted state.</param>
/// <param name="Priority">Higher numbers run first.</param>
/// <param name="Attempts">Number of execution attempts.</param>
/// <param name="NextAttemptUtc">Backoff boundary.</param>
/// <param name="ErrorCode">Content-free failure classification.</param>
public sealed record BlobTransferJob(int SchemaVersion, string Sha256, long Size, BlobTransferDirection Direction,
    BlobTransferState State, int Priority, int Attempts, DateTimeOffset? NextAttemptUtc, string? ErrorCode)
{
    /// <summary>Initial enqueue time. Null for older schema-1 records whose original age is unknown.</summary>
    public DateTimeOffset? CreatedUtc { get; init; }

    /// <summary>When the job became complete or canceled; null while it is not terminal, and for older records.</summary>
    public DateTimeOffset? FinishedUtc { get; init; }

    /// <summary>
    /// Whether a finished download keeps its content pinned (B4). Otherwise the pin is released on completion and the
    /// content stays in the cache only until capacity needs the space, unless another owner (a package, a pending
    /// document) pins it.
    /// </summary>
    public bool KeepOffline { get; init; }
}

/// <summary>Outcome of one bounded drain. Remaining work includes paused/failed jobs requiring host action.</summary>
/// <param name="Completed">Jobs completed by this drain.</param>
/// <param name="HasRemainingWork">Nonterminal work remains, or the bounded scan cannot establish that the queue is empty.</param>
/// <param name="Owned">Whether this caller acquired execution ownership.</param>
public sealed record BlobDrainResult(int Completed, bool HasRemainingWork, bool Owned);

/// <summary>Bounds for a managed transfer drain.</summary>
public sealed class BlobTransferManagerOptions
{
    /// <summary>
    /// Optional host authorization recheck after replacement bytes arrive and before provider verification/publication.
    /// False retains staging and reports authorization-required. Runs outside metadata transactions while this content
    /// is owned. Never acquire a package pointer lock here; read the host's authorization state directly.
    /// </summary>
    public Func<string, long, CancellationToken, ValueTask<bool>>? AuthorizePromotionAsync { get; init; }
    /// <summary>Maximum simultaneous jobs, 1..16. Default 2 leaves room for small urgent work.</summary>
    public int Concurrency { get; init; } = 2;
    /// <summary>Maximum attempt duration before rotating to another job. Partial progress is retained.</summary>
    public TimeSpan AttemptBudget { get; init; } = TimeSpan.FromSeconds(30);
    /// <summary>Maximum jobs read during one drain; pagination exposes the remainder to a later drain.</summary>
    public int ScanLimit { get; init; } = 1000;
    /// <summary>Retry base delay.</summary>
    public TimeSpan RetryDelay { get; init; } = TimeSpan.FromSeconds(2);
    /// <summary>Time source for deterministic scheduling tests.</summary>
    public TimeProvider TimeProvider { get; init; } = TimeProvider.System;
    /// <summary>
    /// How long complete or canceled jobs are kept before a drain removes them with <see cref="BlobTransferManager.ReleaseTerminalAsync"/>
    /// (B4); at most 32 per drain. Removing a job releases its pin, never the content. Default seven days;
    /// <see cref="Timeout.InfiniteTimeSpan"/> keeps them until released explicitly.
    /// </summary>
    public TimeSpan TerminalJobRetention { get; init; } = TimeSpan.FromDays(7);
    /// <summary>
    /// How long a completed upload counts as confirmed by the server for <see cref="BlobTransferManager.EnsureUploadsAsync"/>
    /// (B8). Within it, ReadyToPush trusts the earlier confirmation instead of asking the server again; afterwards it
    /// re-confirms, since the server may have collected an upload no document referenced. Keep it well below the server's
    /// collection grace period. Default ten minutes; <see cref="TimeSpan.Zero"/> confirms on every call.
    /// </summary>
    public TimeSpan UploadConfirmationValidity { get; init; } = TimeSpan.FromMinutes(10);
}

/// <summary>
/// Durable, account-scoped jobs over the existing resumable HTTP blob protocol. Use metadata/cache/transport bound to
/// one account. Endpoint identity partitions jobs; credentials and presigned URLs are never persisted. The host must
/// keep pending-upload bytes pinned until completion/cancellation. Managed caches pin jobs until ReleaseTerminalAsync;
/// other cache implementations require host-owned pinning.
/// </summary>
public sealed partial class BlobTransferManager
{
    private readonly IOrchestrationStore _store;
    private readonly IBlobCache _cache;
    private readonly HttpBlobTransfer _transfer;
    private readonly BlobTransferManagerOptions _options;
    private readonly string _prefix;
    private readonly string _leaseKey;
    private readonly string _cursorKey;
    private readonly SemaphoreSlim _drain = new(1, 1);
    private readonly Dictionary<string, CancellationTokenSource> _running = new(StringComparer.Ordinal);

    /// <summary>Creates a manager. Opening does not execute network work.</summary>
    public BlobTransferManager(IOrchestrationStore store, IBlobCache cache, HttpBlobTransfer transfer, BlobTransferManagerOptions? options = null)
    {
        ArgumentNullException.ThrowIfNull(store);
        ArgumentNullException.ThrowIfNull(cache);
        ArgumentNullException.ThrowIfNull(transfer);
        _store = store;
        _cache = cache;
        _transfer = transfer;
        _options = options ?? new();
        if (_options.Concurrency is < 1 or > 16 || _options.ScanLimit is < 1 or > 10000
            || _options.AttemptBudget <= TimeSpan.Zero || _options.RetryDelay <= TimeSpan.Zero
            || (_options.TerminalJobRetention <= TimeSpan.Zero && _options.TerminalJobRetention != Timeout.InfiniteTimeSpan)
            || _options.UploadConfirmationValidity < TimeSpan.Zero) throw new ArgumentOutOfRangeException(nameof(options));
        var endpoint = transfer.Endpoint;
        if (endpoint.Scheme is not ("http" or "https") || endpoint.UserInfo.Length != 0 || endpoint.Query.Length != 0 || endpoint.Fragment.Length != 0)
            throw new ArgumentException("Blob endpoint must be an HTTP(S) route without embedded credentials, query or fragment.", nameof(transfer));
        var key = Convert.ToHexStringLower(SHA256.HashData(Encoding.UTF8.GetBytes(endpoint.AbsoluteUri.TrimEnd('/'))));
        _prefix = "transfers/" + key + "/";
        _leaseKey = "transfer-owner/" + key;
        _cursorKey = "transfer-scan/" + key;
    }

    /// <summary>Notification after durable state transitions. Observers must re-read; notifications can be lost across restarts.</summary>
    public event Action? Changed;

    /// <summary>
    /// A ReadyToPush helper for at most 256 application-selected local prerequisites. Enqueues idempotently, drains within
    /// budget and returns true only when each upload is authority-confirmed complete. Server handlers must still validate
    /// blob availability/authorization. Pass only prerequisites this device must upload, not every remote reference.
    /// </summary>
    public async ValueTask<bool> EnsureUploadsAsync(IReadOnlyList<BlobReference> prerequisites, TimeSpan budget, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(prerequisites);
        using var deadline = new CooperativeDeadline(budget, _options.TimeProvider, cancellationToken, "upload_prerequisites");
        cancellationToken = deadline.Token;
        if (prerequisites.Count > 256) throw new ArgumentException("Upload prerequisites are bounded to 256 items.", nameof(prerequisites));
        var items = prerequisites.ToArray();
        // Validate the complete request before creating durable jobs.
        foreach (var item in items)
        { ArgumentNullException.ThrowIfNull(item); _ = Key(item.Sha256, BlobTransferDirection.Upload); ArgumentOutOfRangeException.ThrowIfNegative(item.Size); }
        if (items.GroupBy(item => item.Sha256).Any(group => group.Select(item => item.Size).Distinct().Count() != 1))
            throw new ArgumentException("One hash cannot have different prerequisite lengths.", nameof(prerequisites));
        foreach (var item in items.DistinctBy(item => item.Sha256))
        {
            await EnqueueAsync(item.Sha256, item.Size, BlobTransferDirection.Upload, priority: 1, cancellationToken).ConfigureAwait(false);
            // Complete is historical. The server may have collected an unpublished upload during a long offline period.
            var key = Key(item.Sha256, BlobTransferDirection.Upload);
            while (await _store.ReadAsync(key, cancellationToken).ConfigureAwait(false) is { } record)
            {
                var job = Decode(record);
                if (job.State != BlobTransferState.Complete) break; // Never override a concurrent pause/cancel/failure.
                // Confirmed recently enough (B8): trust it rather than asking the server on every ReadyToPush.
                if (job.FinishedUtc is { } confirmed && _options.TimeProvider.GetUtcNow() - confirmed < _options.UploadConfirmationValidity) break;
                if (await _store.TryWriteAsync([new(key, record.Revision, Encode(job with { State = BlobTransferState.Queued, NextAttemptUtc = null, ErrorCode = null }))], cancellationToken: cancellationToken).ConfigureAwait(false))
                { Notify(); break; }
            }
        }
        if (items.Length == 0) return true;
        await DrainAsync(deadline.Remaining, cancellationToken).ConfigureAwait(false);
        foreach (var item in items)
            if ((await GetAsync(item.Sha256, BlobTransferDirection.Upload, cancellationToken).ConfigureAwait(false))?.State != BlobTransferState.Complete) return false;
        return true;
    }

    private string Key(string hash, BlobTransferDirection direction)
    {
        ArgumentNullException.ThrowIfNull(hash);
        if (hash.Length != 64 || hash.Any(c => !(c is >= '0' and <= '9' or >= 'a' and <= 'f'))) throw new ArgumentException("Expected a lowercase SHA-256.", nameof(hash));
        if (!Enum.IsDefined(direction)) throw new ArgumentOutOfRangeException(nameof(direction));
        return _prefix + (direction == BlobTransferDirection.Upload ? "up/" : "down/") + hash;
    }

    private static string Encode(BlobTransferJob job) => JsonSerializer.Serialize(job, TransferJson.Default.BlobTransferJob);
    private static BlobTransferJob Decode(OrchestrationRecord record)
    {
        var job = JsonSerializer.Deserialize(record.Payload, TransferJson.Default.BlobTransferJob)!;
        if (job.SchemaVersion != 1) throw new LocalStoreUnavailableException("outdated", "Unsupported transfer job schema; nothing was changed.");
        return job;
    }

    /// <summary>
    /// Queues/deduplicates an exact endpoint/hash/direction job. Existing terminal jobs remain terminal until explicitly
    /// resumed. With <paramref name="keepOffline"/>, a download keeps its content pinned after it finished (B4); asking for
    /// it again on an existing job turns it on.
    /// </summary>
    public async Task<BlobTransferJob> EnqueueAsync(string sha256, long size, BlobTransferDirection direction, int priority = 0, CancellationToken cancellationToken = default, bool keepOffline = false)
    {
        ArgumentOutOfRangeException.ThrowIfNegative(size);
        var key = Key(sha256, direction);
        await using var contentLock = _cache is ManagedBlobCache locked
            ? await locked.AcquireTransferAsync(sha256, cancellationToken).ConfigureAwait(false) : null;
        await FinishReleaseAsync(key, sha256, cancellationToken).ConfigureAwait(false);
        while (true)
        {
            var existing = await _store.ReadAsync(key, cancellationToken).ConfigureAwait(false);
            if (existing is not null)
            {
                var job = Decode(existing);
                if (job.Size != size) throw new ArgumentException("The same content identity was queued with a different length.", nameof(size));
                if (!keepOffline || job.KeepOffline) return job;
                var kept = job with { KeepOffline = true };
                if (_cache is ManagedBlobCache keeping) await keeping.PinAsync(sha256, key, cancellationToken).ConfigureAwait(false);
                if (await _store.TryWriteAsync([new(key, existing.Revision, Encode(kept))], cancellationToken: cancellationToken).ConfigureAwait(false)) { Notify(); return kept; }
                continue;
            }
            var created = new BlobTransferJob(1, sha256, size, direction, BlobTransferState.Queued, priority, 0, null, null)
                { CreatedUtc = _options.TimeProvider.GetUtcNow(), KeepOffline = keepOffline };
            if (_cache is ManagedBlobCache managed) await managed.PinAsync(sha256, key, cancellationToken).ConfigureAwait(false);
            if (await _store.TryWriteAsync([new(key, null, Encode(created))], cancellationToken: cancellationToken).ConfigureAwait(false)) { Notify(); return created; }
        }
    }

    /// <summary>Reads one persisted job.</summary>
    public async Task<BlobTransferJob?> GetAsync(string sha256, BlobTransferDirection direction, CancellationToken cancellationToken = default) =>
        await _store.ReadAsync(Key(sha256, direction), cancellationToken).ConfigureAwait(false) is { } record ? Decode(record) : null;

    /// <summary>
    /// Removes a complete/canceled job and releases its managed-cache pin. Pending documents/packages must own separate
    /// pins before calling. A durable cleanup record recovers interruption between record removal and unpinning;
    /// call ReconcileReleasedAsync on startup or maintenance, or repeat this operation.
    /// </summary>
    public async Task<bool> ReleaseTerminalAsync(string sha256, BlobTransferDirection direction, CancellationToken cancellationToken = default)
    {
        var key = Key(sha256, direction);
        await using var contentLock = _cache is ManagedBlobCache managed
            ? await managed.AcquireTransferAsync(sha256, cancellationToken).ConfigureAwait(false) : null;
        var record = await _store.ReadAsync(key, cancellationToken).ConfigureAwait(false);
        if (record is null) { await FinishReleaseAsync(key, sha256, cancellationToken).ConfigureAwait(false); return true; }
        if (Decode(record).State is not (BlobTransferState.Complete or BlobTransferState.Canceled)) return false;
        var cleanup = await _store.ReadAsync(ReleaseKey(key), cancellationToken).ConfigureAwait(false);
        if (!await _store.TryWriteAsync([new(key, record.Revision, null), new(ReleaseKey(key), cleanup?.Revision, "1")], cancellationToken: cancellationToken).ConfigureAwait(false)) return false;
        await FinishReleaseAsync(key, sha256, cancellationToken).ConfigureAwait(false);
        Notify();
        return true;
    }

    private static string ReleaseKey(string jobKey) => "transfer-cleanup/v1/" + jobKey;

    // Caller holds the physical content lock. A new enqueue first finishes old cleanup, then creates its pin/job.
    private async Task FinishReleaseAsync(string key, string hash, CancellationToken ct)
    {
        var journal = await _store.ReadAsync(ReleaseKey(key), ct).ConfigureAwait(false);
        if (journal is null) return;
        if (journal.Payload != "1") throw new LocalStoreUnavailableException("outdated", "Unsupported transfer cleanup journal; pins retained.");
        if (await _store.ReadAsync(key, ct).ConfigureAwait(false) is null && _cache is ManagedBlobCache managed)
            await managed.UnpinAsync(hash, key, ct).ConfigureAwait(false);
        if (!await _store.TryWriteAsync([new(journal.Key, journal.Revision, null)], cancellationToken: ct).ConfigureAwait(false))
            throw new IOException("Transfer cleanup changed outside content ownership.");
    }

    /// <summary>
    /// Finishes at most limit terminal-job pin releases after interruption. Other owners are preserved. Repeat while the
    /// returned count equals limit. Run within the host's account lifetime scope; cancellation retains the cleanup journal.
    /// </summary>
    public async Task<int> ReconcileReleasedAsync(int limit = 100, CancellationToken cancellationToken = default)
    {
        if (limit is < 1 or > 1000) throw new ArgumentOutOfRangeException(nameof(limit));
        var records = await _store.ReadPageAsync(ReleaseKey(_prefix), null, limit, cancellationToken).ConfigureAwait(false);
        foreach (var record in records)
        {
            var key = record.Key["transfer-cleanup/v1/".Length..];
            var hash = key[(key.LastIndexOf('/') + 1)..];
            if (key != Key(hash, BlobTransferDirection.Download) && key != Key(hash, BlobTransferDirection.Upload))
                throw new InvalidDataException("Invalid transfer cleanup identity; pins retained.");
            await using var held = _cache is ManagedBlobCache managed ? await managed.AcquireTransferAsync(hash, cancellationToken).ConfigureAwait(false) : null;
            await FinishReleaseAsync(key, hash, cancellationToken).ConfigureAwait(false);
        }
        return records.Count;
    }

    /// <summary>After a host restores credentials, resumes only a credential-waiting job. A concurrent pause/cancel is preserved.</summary>
    public async Task<bool> ResumeCredentialWaitAsync(string sha256, BlobTransferDirection direction, CancellationToken cancellationToken = default)
    {
        var key = Key(sha256, direction);
        while (await _store.ReadAsync(key, cancellationToken).ConfigureAwait(false) is { } record)
        {
            var job = Decode(record);
            if (job.State != BlobTransferState.WaitingForCredentials) return false;
            if (await _store.TryWriteAsync([new(key, record.Revision, Encode(job with { State = BlobTransferState.Queued, NextAttemptUtc = null, ErrorCode = null }))], cancellationToken: cancellationToken).ConfigureAwait(false))
            { Notify(); return true; }
        }
        return false;
    }

    /// <summary>Pauses, cancels or resumes a job. Cancellation never claims to undo a committed upload.</summary>
    public async Task SetStateAsync(string sha256, BlobTransferDirection direction, BlobTransferState state, CancellationToken cancellationToken = default)
    {
        if (state is not (BlobTransferState.Queued or BlobTransferState.Paused or BlobTransferState.Canceled)) throw new ArgumentOutOfRangeException(nameof(state));
        var key = Key(sha256, direction);
        while (await _store.ReadAsync(key, cancellationToken).ConfigureAwait(false) is { } record)
        {
            var job = Decode(record);
            var finished = state == BlobTransferState.Canceled ? _options.TimeProvider.GetUtcNow() : (DateTimeOffset?)null;
            if (await _store.TryWriteAsync([new(key, record.Revision, Encode(job with { State = state, NextAttemptUtc = null, ErrorCode = null, FinishedUtc = finished }))], cancellationToken: cancellationToken).ConfigureAwait(false))
            {
                lock (_running) if (_running.TryGetValue(key, out var running)) running.Cancel();
                Notify();
                return;
            }
        }
        throw new KeyNotFoundException("Transfer job not found.");
    }

    /// <summary>Drains one bounded queue window. A restarted worker resumes Running jobs from verified cache/server offsets.</summary>
    public async Task<BlobDrainResult> DrainAsync(TimeSpan budget, CancellationToken cancellationToken = default)
    {
        using var deadline = new CooperativeDeadline(budget, _options.TimeProvider, cancellationToken, "transfer_drain");
        var acquired = false;
        var completed = 0;
        var owned = false;
        try
        {
            await _drain.WaitAsync(deadline.Token).ConfigureAwait(false);
            acquired = true;
            await using var lease = await ExecutionLease.TryAcquireAsync(_store, _leaseKey, TimeSpan.FromSeconds(30), _options.TimeProvider, deadline.Token).ConfigureAwait(false);
            if (lease is null) return new(0, true, false);
            using var observation = deadline.ObserveLease(lease.Lost);
            owned = true;
            using var stopping = CancellationTokenSource.CreateLinkedTokenSource(deadline.Token, lease.Lost);
            using var cause = deadline.TrackToken(stopping.Token, lease.Lost);
            var records = new List<OrchestrationRecord>();
            var cursor = await _store.ReadAsync(_cursorKey, stopping.Token).ConfigureAwait(false);
            string? after = cursor?.Payload;
            var startedAfter = after;
            var exhausted = false;
            while (records.Count < _options.ScanLimit)
            {
                var count = Math.Min(1000, _options.ScanLimit - records.Count);
                var page = await _store.ReadPageAsync(_prefix, after, count, stopping.Token).ConfigureAwait(false);
                records.AddRange(page);
                if (page.Count > 0) after = page[^1].Key;
                if (page.Count < count) { exhausted = true; break; }
            }
            await _store.TryWriteAsync([new(_cursorKey, cursor?.Revision, exhausted ? null : after)], lease.Fence, stopping.Token).ConfigureAwait(false);
            var eligible = records.Select(r => (Record: r, Job: Decode(r))).Where(r =>
                r.Job.State is BlobTransferState.Queued or BlobTransferState.Running or BlobTransferState.WaitingForConnectivity
                && (r.Job.NextAttemptUtc is null || r.Job.NextAttemptUtc <= _options.TimeProvider.GetUtcNow()))
                .OrderByDescending(r => r.Job.Priority).ThenBy(r => r.Job.Attempts).ThenBy(r => r.Record.Key, StringComparer.Ordinal).ToArray();
            using var slots = new SemaphoreSlim(_options.Concurrency);
            var tasks = eligible.Select(async item =>
            {
                try { await slots.WaitAsync(stopping.Token).ConfigureAwait(false); }
                catch (OperationCanceledException) { return; }
                try { if (await RunAsync(item.Record, item.Job, lease.Fence, stopping.Token).ConfigureAwait(false)) Interlocked.Increment(ref completed); }
                catch (Exception error) when (error is not OperationCanceledException)
                {
                    // A fault around a job (its lock, its state write) leaves it for the next drain; the others continue (B5).
                }
                finally { slots.Release(); }
            });
            await Task.WhenAll(tasks).ConfigureAwait(false);
            cancellationToken.ThrowIfCancellationRequested();
            await PruneAsync(records, stopping.Token).ConfigureAwait(false);
            // Scan the same bounded window again; if a full window was read there may also be work beyond it.
            var remaining = !exhausted || startedAfter is not null;
            foreach (var record in records)
            {
                var current = await _store.ReadAsync(record.Key, stopping.Token).ConfigureAwait(false);
                if (current is not null && Decode(current).State is not (BlobTransferState.Complete or BlobTransferState.Canceled)) remaining = true;
            }
            return new(completed, remaining, true);
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested) { return new(completed, true, owned); }
        finally { if (acquired) _drain.Release(); }
    }

    private async Task<bool> RunAsync(OrchestrationRecord record, BlobTransferJob job, OrchestrationFence fence, CancellationToken stopping)
    {
        using var attempt = new CooperativeDeadline(_options.AttemptBudget, _options.TimeProvider, stopping, "transfer_attempt");
        using var token = CancellationTokenSource.CreateLinkedTokenSource(attempt.Token);
        using var cause = attempt.TrackToken(token.Token);
        lock (_running) _running[record.Key] = token;
        try
        {
            var managed = _cache as ManagedBlobCache;
            await using var contentLock = managed is not null
                ? await managed.AcquireTransferAsync(job.Sha256, token.Token).ConfigureAwait(false) : null;
            // A download finished earlier released its pin (B4); a resumed one holds it again while it runs.
            if (managed is not null && job.Direction == BlobTransferDirection.Download) await managed.PinAsync(job.Sha256, record.Key, token.Token).ConfigureAwait(false);
            job = job with { State = BlobTransferState.Running, Attempts = job.Attempts + 1, ErrorCode = null, FinishedUtc = null };
            _ = attempt.Remaining;
            if (!await _store.TryWriteAsync([new(record.Key, record.Revision, Encode(job))], fence, token.Token).ConfigureAwait(false)) return false;
            record = (await _store.ReadAsync(record.Key, token.Token).ConfigureAwait(false))!;
            if (record.Payload != Encode(job)) return false;
            Notify();
            try
            {
                if (job.Direction == BlobTransferDirection.Download)
                {
                    await DownloadManagedAsync(job, fence, token.Token).ConfigureAwait(false);
                    if (await _cache.SizeAsync(job.Sha256, token.Token).ConfigureAwait(false) != job.Size) throw new BlobCorruptedException("Verified content has an unexpected length.");
                }
                else
                {
                    if (await _cache.SizeAsync(job.Sha256, token.Token).ConfigureAwait(false) != job.Size) throw new FileNotFoundException("Verified upload content is unavailable.");
                    await _transfer.UploadAsync(job.Sha256, new CacheSource(_cache, job.Sha256, job.Size), token.Token).ConfigureAwait(false);
                }
                _ = attempt.Remaining;
                token.Token.ThrowIfCancellationRequested();
                job = job with { State = BlobTransferState.Complete, NextAttemptUtc = null, FinishedUtc = _options.TimeProvider.GetUtcNow() };
            }
            catch (OperationCanceledException) { job = job with { State = BlobTransferState.Queued, ErrorCode = "interrupted", NextAttemptUtc = null }; }
            catch (BlobVerificationException error) { job = job with { State = BlobTransferState.Failed, ErrorCode = error.Code }; }
            catch (BlobCapacityException) { job = job with { State = BlobTransferState.Failed, ErrorCode = "capacity-required" }; }
            // A locked key opens again later (device unlocked, user signed in): retry with backoff instead of failing (B5).
            catch (ReplicaKeyUnavailableException error) when (error.Locked) { job = Deferred(job, "key-locked"); }
            catch (ReplicaKeyUnavailableException) { job = job with { State = BlobTransferState.Failed, ErrorCode = "key-unavailable" }; }
            catch (CryptographicException) { job = job with { State = BlobTransferState.Failed, ErrorCode = "authentication-failed" }; }
            catch (BlobCorruptedException) { job = job with { State = BlobTransferState.Failed, ErrorCode = "hash-or-length-mismatch" }; }
            catch (InvalidDataException) { job = job with { State = BlobTransferState.Failed, ErrorCode = "invalid-transfer-data" }; }
            catch (FileNotFoundException) { job = job with { State = BlobTransferState.Failed, ErrorCode = "missing-local-content" }; }
            catch (HttpRequestException error) when (error.StatusCode is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden)
            { job = job with { State = BlobTransferState.WaitingForCredentials, ErrorCode = "credentials-required" }; }
            catch (HttpRequestException error) when (error.StatusCode is HttpStatusCode.NotFound or HttpStatusCode.RequestEntityTooLarge)
            { job = job with { State = BlobTransferState.Failed, ErrorCode = error.StatusCode == HttpStatusCode.NotFound ? "not-found" : "too-large" }; }
            catch (Exception error) when (error is HttpRequestException or IOException) { job = Deferred(job, "unavailable"); }
            // Anything else is recorded on this job (B5): never left Running, never stopping the drain. A few retries cover
            // transient faults; a persistent one needs a host decision.
            catch (Exception) when (job.Attempts < UnexpectedRetries) { job = Deferred(job, "unexpected-error"); }
            catch (Exception) { job = job with { State = BlobTransferState.Failed, ErrorCode = "unexpected-error" }; }
            await ReconcileRepairAsync(job, fence).ConfigureAwait(false);
            // A concurrent pause/cancel/resume changes the revision and wins over this worker's completion.
            var saved = await _store.TryWriteAsync([new(record.Key, record.Revision, Encode(job))], fence, CancellationToken.None).ConfigureAwait(false);
            if (saved && managed is not null && job is { State: BlobTransferState.Complete, Direction: BlobTransferDirection.Download, KeepOffline: false })
            {
                // B4: the content is verified and stays until capacity needs it; owners that must keep it pin it themselves.
                await managed.UnpinAsync(job.Sha256, record.Key, CancellationToken.None).ConfigureAwait(false);
            }
            if (saved) Notify();
            return saved && job.State == BlobTransferState.Complete;
        }
        catch (OperationCanceledException) { return false; }
        finally { lock (_running) _running.Remove(record.Key); }
    }

    private const int UnexpectedRetries = 5;

    private BlobTransferJob Deferred(BlobTransferJob job, string code) => job with
    {
        State = BlobTransferState.WaitingForConnectivity,
        ErrorCode = code,
        NextAttemptUtc = _options.TimeProvider.GetUtcNow() + _options.RetryDelay * Math.Min(128, Math.Pow(2, Math.Min(job.Attempts - 1, 7))),
    };

    /// <summary>
    /// Lists at most <paramref name="limit"/> jobs (1..1000), optionally only those in <paramref name="state"/>, in key order
    /// (B5). Reads at most the options' scan limit of job records.
    /// </summary>
    public async Task<IReadOnlyList<BlobTransferJob>> ListAsync(BlobTransferState? state = null, int limit = 100, CancellationToken cancellationToken = default)
    {
        if (limit is < 1 or > 1000) throw new ArgumentOutOfRangeException(nameof(limit));
        var found = new List<BlobTransferJob>();
        string? after = null;
        var scanned = 0;
        while (found.Count < limit && scanned < _options.ScanLimit)
        {
            var page = await _store.ReadPageAsync(_prefix, after, Math.Min(256, _options.ScanLimit - scanned), cancellationToken).ConfigureAwait(false);
            if (page.Count == 0) break;
            scanned += page.Count;
            after = page[^1].Key;
            foreach (var record in page)
            {
                var job = Decode(record);
                if (state is null || job.State == state)
                {
                    found.Add(job);
                    if (found.Count == limit) break;
                }
            }
        }

        return found;
    }

    /// <summary>
    /// After the host restored credentials, resumes every job waiting for them, at most <paramref name="limit"/> (B5).
    /// Returns how many resumed; concurrent pauses and cancellations are preserved.
    /// </summary>
    public async Task<int> ResumeCredentialWaitsAsync(int limit = 1000, CancellationToken cancellationToken = default)
    {
        var resumed = 0;
        foreach (var job in await ListAsync(BlobTransferState.WaitingForCredentials, limit, cancellationToken).ConfigureAwait(false))
        {
            if (await ResumeCredentialWaitAsync(job.Sha256, job.Direction, cancellationToken).ConfigureAwait(false)) resumed++;
        }

        return resumed;
    }

    /// <summary>Releases at most 32 finished jobs of the scanned window older than the retention (B4).</summary>
    private async Task PruneAsync(List<OrchestrationRecord> scanned, CancellationToken cancellationToken)
    {
        if (_options.TerminalJobRetention == Timeout.InfiniteTimeSpan) return;
        var horizon = _options.TimeProvider.GetUtcNow() - _options.TerminalJobRetention;
        var pruned = 0;
        foreach (var record in scanned)
        {
            if (pruned == 32) return;
            var job = Decode(record);
            if (job.State is BlobTransferState.Complete or BlobTransferState.Canceled && job.FinishedUtc is { } finished && finished < horizon
                && await ReleaseTerminalAsync(job.Sha256, job.Direction, cancellationToken).ConfigureAwait(false))
            {
                pruned++;
            }
        }
    }

    private void Notify()
    {
        foreach (var observer in Changed?.GetInvocationList() ?? [])
            try { ((Action)observer)(); } catch { /* A UI observer cannot undo a durable transition. */ }
    }

    private sealed class CacheSource(IBlobCache cache, string hash, long length) : IBlobSource
    {
        public long Length => length;
        public async ValueTask<Stream> OpenAsync(long offset, CancellationToken cancellationToken = default)
        {
            var stream = await cache.OpenReadAsync(hash, cancellationToken).ConfigureAwait(false) ?? throw new FileNotFoundException("Verified upload content is unavailable.");
            stream.Position = offset;
            return stream;
        }
    }
}

[JsonSerializable(typeof(BlobTransferJob))]
internal partial class TransferJson : JsonSerializerContext;
