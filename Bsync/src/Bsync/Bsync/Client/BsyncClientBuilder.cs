using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;
using Bsync.Documents;
using Bsync.Protocol;
using Bsync.Storage;
using Bsync.Transport;
using Microsoft.Extensions.DependencyInjection;

namespace Bsync.Client;

/// <summary>
/// Where a client keeps its replicas (D2). <c>UseIndexedDb</c> (Bsync.Blazor) and <c>UseSqlite</c> (Bsync.Storage.Sqlite)
/// provide one; implement it for another store.
/// </summary>
public interface IBsyncClientStorage
{
    /// <summary>
    /// Completes a collection's session options with how its replica is opened (and, where it applies, deleted, leased
    /// between tabs and woken by the platform). Return a copy (<c>options with { … }</c>).
    /// </summary>
    SyncSessionOptions<TDocument> Configure<TDocument>(IServiceProvider services, BsyncCollection<TDocument> collection, SyncSessionOptions<TDocument> options)
        where TDocument : class, ISyncEntity;
}

/// <summary>A collection registered with <see cref="BsyncClientServiceCollectionExtensions.AddBsync"/> (D2).</summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
/// <param name="Name">The collection name, used in endpoint paths, store names and leases.</param>
/// <param name="DocumentType">Source-generated JSON metadata for the document type.</param>
/// <param name="Indexes">The secondary indexes the replica maintains (ADR-018).</param>
public sealed record BsyncCollection<TDocument>(string Name, JsonTypeInfo<TDocument> DocumentType, IReadOnlyList<SyncIndex<TDocument>> Indexes)
    where TDocument : class, ISyncEntity;

/// <summary>
/// Builds a client's synchronized collections in one place (D2): the server, the storage and the collections. Each
/// collection becomes an <see cref="ISyncCollection{TDocument}"/> and a <see cref="SyncSession{TDocument}"/> in the
/// container, wired with a JSON cloner, an HTTP transport, a per-account replica and, in browsers, the tab lease and
/// peer channel. The constructors and <c>AddLocalSyncCollection</c> remain for tests and custom hosts.
/// </summary>
/// <example>
/// <code>
/// builder.Services.AddBsync(bsync => bsync
///     .UseHttp(new Uri(builder.HostEnvironment.BaseAddress))
///     .UseIndexedDb()
///     .AddCollection&lt;Note&gt;("notes", NotesJson.Default));
/// </code>
/// </example>
public sealed class BsyncClientBuilder
{
    private readonly List<Action> _collections = [];
    private int _collectionCount;

    // C3: one batcher per account, shared by its collections, so their pulls and pushes go out together.
    private readonly System.Collections.Concurrent.ConcurrentDictionary<string, HttpPullBatch> _batches = new(StringComparer.Ordinal);
    private Func<IServiceProvider, HttpClient>? _http;
    private Func<IServiceProvider, CancellationToken, Task<string>>? _account;

    internal BsyncClientBuilder(IServiceCollection services) => Services = services;

    /// <summary>The container the collections are registered in.</summary>
    public IServiceCollection Services { get; }

    /// <summary>The server's base address, set by <see cref="UseHttp"/>.</summary>
    public Uri? Server { get; private set; }

    /// <summary>The replica storage, set by <see cref="UseStorage"/> or an extension such as <c>UseIndexedDb</c>.</summary>
    public IBsyncClientStorage? Storage { get; private set; }

    /// <summary>
    /// Replicates over HTTP with the server at <paramref name="server"/> (the endpoints of <c>MapBsync</c> or
    /// <c>MapSyncCollections</c> under <c>sync/</c>). <paramref name="client"/> supplies the HTTP client, for example one
    /// that attaches credentials; by default one client with that base address is shared by every collection.
    /// </summary>
    public BsyncClientBuilder UseHttp(Uri server, Func<IServiceProvider, HttpClient>? client = null)
    {
        ArgumentNullException.ThrowIfNull(server);
        Server = server;
        HttpClient? shared = null;
        _http = client ?? (_ => shared ??= new HttpClient { BaseAddress = server });
        return this;
    }

    /// <summary>Keeps replicas in <paramref name="storage"/>.</summary>
    public BsyncClientBuilder UseStorage(IBsyncClientStorage storage)
    {
        Storage = storage ?? throw new ArgumentNullException(nameof(storage));
        return this;
    }

    /// <summary>Keeps replicas in memory: for tests and demos only (pending changes are lost when the process ends).</summary>
    public BsyncClientBuilder UseInMemory() => UseStorage(new InMemoryClientStorage());

    private sealed class InMemoryClientStorage : IBsyncClientStorage
    {
        public SyncSessionOptions<TDocument> Configure<TDocument>(IServiceProvider services, BsyncCollection<TDocument> collection, SyncSessionOptions<TDocument> options)
            where TDocument : class, ISyncEntity
        {
            var clone = DocumentCloner.Json(collection.DocumentType);
            return options with
            {
                Host = "memory",
                OpenReplica = (account, _) => Task.FromResult(new LocalReplica<TDocument>(new InMemoryLocalStore<TDocument>(clone), $"{account}-{Guid.NewGuid():N}")),
            };
        }
    }

    /// <summary>
    /// Resolves the signed-in account; each account has its own replicas. Default: <c>"default"</c> (single-user apps).
    /// </summary>
    public BsyncClientBuilder UseAccount(Func<IServiceProvider, CancellationToken, Task<string>> resolveAccount)
    {
        _account = resolveAccount ?? throw new ArgumentNullException(nameof(resolveAccount));
        return this;
    }

    /// <summary>
    /// Adds a synchronized collection. <paramref name="json"/> is the app's source-generated JSON context; it must
    /// declare <typeparamref name="TDocument"/> and the four protocol types (<c>PullRequest</c>, <c>PullResult&lt;T&gt;</c>,
    /// <c>PushRequest&lt;T&gt;</c>, <c>PushResult&lt;T&gt;</c>). <paramref name="schemaId"/> is sent as <c>Bsync-Schema</c>
    /// and must be one the server supports; default <c>"{name}-v1"</c>, the server builder's default too.
    /// </summary>
    public BsyncClientBuilder AddCollection<TDocument>(
        string name,
        JsonSerializerContext json,
        string? schemaId = null,
        IEnumerable<SyncIndex<TDocument>>? indexes = null,
        Func<SyncSessionOptions<TDocument>, SyncSessionOptions<TDocument>>? configure = null)
        where TDocument : class, ISyncEntity
    {
        ArgumentNullException.ThrowIfNull(json);
        if (!SyncIds.IsValid(name))
        {
            throw new ArgumentException("The collection name must be a valid identifier.", nameof(name));
        }

        var documentType = json.GetTypeInfo(typeof(TDocument)) as JsonTypeInfo<TDocument>
            ?? throw new ArgumentException($"{json.GetType().Name} has no metadata for {typeof(TDocument).Name}.", nameof(json));
        var types = SyncJsonTypes<TDocument>.From(json);
        var collection = new BsyncCollection<TDocument>(name, documentType, LocalStoreIndexing.Validate(indexes));
        var schema = schemaId ?? DefaultSchemaId(name);
        _collectionCount++;
        _collections.Add(() => Services.AddSingleton(sp =>
        {
            var subscriptions = new SyncSubscriptions<TDocument>();
            subscriptions.Changed += () => sp.GetService<SyncSession<TDocument>>()?.RequestSync();
            return subscriptions;
        }));
        _collections.Add(() => Services.AddLocalSyncCollection<TDocument>(
            sp =>
            {
                var http = _http ?? throw new InvalidOperationException("Call UseHttp before AddBsync completes.");
                var storage = Storage ?? throw new InvalidOperationException("Choose where replicas live (UseIndexedDb, UseSqlite or UseStorage).");
                // C1: the transport pulls per sync-rule subscription when the app subscribes; otherwise it passes through.
                var subscriptions = sp.GetRequiredService<SyncSubscriptions<TDocument>>();
                var options = new SyncSessionOptions<TDocument>
                {
                    Cloner = DocumentCloner.Json(documentType),
                    CreateTransport = account => new SubscriptionTransport<TDocument>(
                        new HttpSyncTransport<TDocument>(
                            http(sp),
                            new HttpSyncTransportOptions
                            {
                                Collection = name,
                                SchemaId = schema,
                                PullBatch = _collectionCount > 1 ? _batches.GetOrAdd(account, _ => new HttpPullBatch(http(sp), schema)) : null,
                            },
                            types),
                        subscriptions),
                    OpenReplica = static (_, _) => throw new InvalidOperationException("The storage did not set OpenReplica."),
                    LiveHints = true,
                };
                options = storage.Configure(sp, collection, options);
                return configure is null ? options : configure(options);
            },
            _account));
        return this;
    }

    /// <summary>The schema id <see cref="AddCollection"/> uses when none is given: <c>"{name}-v1"</c>.</summary>
    public static string DefaultSchemaId(string name) => name + "-v1";

    internal void Complete()
    {
        if (Server is null)
        {
            throw new InvalidOperationException("Call UseHttp(server) in AddBsync.");
        }

        if (Storage is null)
        {
            throw new InvalidOperationException("Choose where replicas live in AddBsync: UseIndexedDb (Bsync.Blazor), UseSqlite (Bsync.Storage.Sqlite) or UseStorage.");
        }

        foreach (var register in _collections)
        {
            register();
        }
    }
}

/// <summary>The one-call client registration (D2).</summary>
public static class BsyncClientServiceCollectionExtensions
{
    /// <summary>
    /// Registers the client's synchronized collections: <c>services.AddBsync(b =&gt; b.UseHttp(url).UseIndexedDb().AddCollection&lt;Note&gt;("notes", json))</c>.
    /// Inject <see cref="ISyncCollection{TDocument}"/> to read and write, and <see cref="SyncSession{TDocument}"/> for status.
    /// </summary>
    public static IServiceCollection AddBsync(this IServiceCollection services, Action<BsyncClientBuilder> configure)
    {
        ArgumentNullException.ThrowIfNull(services);
        ArgumentNullException.ThrowIfNull(configure);
        var builder = new BsyncClientBuilder(services);
        configure(builder);
        builder.Complete();
        return services;
    }
}
