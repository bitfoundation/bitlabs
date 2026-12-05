using Bsync.Conflicts;
using Bsync.Storage;
using Microsoft.Extensions.Logging;
using Microsoft.Extensions.Logging.Abstractions;

namespace Bsync.Client;

/// <summary>A local replica opened for one account: its store and the HLC node id to stamp writes with.</summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
/// <param name="Store">The durable local store (disposed by the session if it implements <see cref="IAsyncDisposable"/>).</param>
/// <param name="NodeId">A node id unique to this replica incarnation (for example <see cref="ReplicaIdentity.Incarnation"/>).</param>
public sealed record LocalReplica<TDocument>(ILocalStore<TDocument> Store, string NodeId)
    where TDocument : class, ISyncEntity
{
    /// <summary>
    /// Whether the platform protects the replica's storage from eviction (a browser's persistent storage), or
    /// <see langword="null"/> when unknown or not applicable. Reported in <see cref="SyncStatus.PersistentStorage"/>.
    /// </summary>
    public bool? PersistentStorage { get; init; }

    /// <summary>
    /// Reads the platform's storage estimate (E3), reported in <see cref="SyncStatus.Storage"/> at most every
    /// <see cref="SyncSessionOptions{TDocument}.StorageCheckInterval"/>. Optional; the browser registration sets it.
    /// </summary>
    public Func<CancellationToken, Task<StorageEstimate?>>? EstimateStorage { get; init; }

    /// <summary>
    /// Asks the platform again to protect the replica from eviction (E3). While <see cref="PersistentStorage"/> is
    /// <see langword="false"/>, the session asks at most every <see cref="SyncSessionOptions{TDocument}.PersistenceRetryInterval"/>,
    /// because browsers grant it later (for example once the site is installed or used often). Optional.
    /// </summary>
    public Func<CancellationToken, Task<bool>>? RequestPersistence { get; init; }
}
