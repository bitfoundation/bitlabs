namespace Bsync.Server;

/// <summary>The state of one feed (a collection's scope) for operators (O2).</summary>
/// <param name="Scope">The scope (usually a tenant).</param>
/// <param name="Head">The highest version issued.</param>
/// <param name="PurgedThrough">The retention horizon: tombstones at or below it are gone.</param>
/// <param name="Accepted">Receipts of accepted operations still kept.</param>
/// <param name="Conflicts">Receipts of operations answered with a conflict still kept.</param>
/// <param name="Rejections">Receipts of rejected operations still kept.</param>
public sealed record SyncFeedState(string Scope, long Head, long PurgedThrough, long Accepted, long Conflicts, long Rejections);

/// <summary>
/// What an operator can see and do on an authority (O2), mapped as HTTP by <c>MapBsyncAdmin</c>
/// (Bsync.Server.AspNetCore): feed heads, retention horizons and receipt counts per scope, the epoch, and starting a new
/// epoch after a restore.
/// </summary>
public interface ISyncAdministration
{
    /// <summary>Identifies the authority's feed history; changes with <see cref="BeginNewEpochAsync"/>.</summary>
    string Epoch { get; }

    /// <summary>The state of every feed of the collection.</summary>
    Task<IReadOnlyList<SyncFeedState>> GetFeedStatesAsync(CancellationToken cancellationToken = default);

    /// <summary>Starts a new epoch above <paramref name="versionFloor"/> (after a restore; replicas reset).</summary>
    Task BeginNewEpochAsync(long versionFloor, CancellationToken cancellationToken = default);
}
