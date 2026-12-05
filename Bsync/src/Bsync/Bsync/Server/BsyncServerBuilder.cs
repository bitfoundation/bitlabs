using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;
using Bsync.Documents;
using Bsync.Protocol;
using Microsoft.Extensions.DependencyInjection;

namespace Bsync.Server;

/// <summary>
/// A collection registered with <see cref="BsyncServerServiceCollectionExtensions.AddBsyncServer"/> (D3), with the
/// application hooks every authority supports. Change hooks with <c>collection with { … }</c> in the
/// <c>configure</c> callback of <see cref="BsyncServerBuilder.AddCollection{TDocument}"/>.
/// </summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
/// <param name="Name">The collection name (endpoint path and storage key).</param>
/// <param name="SchemaId">The schema id clients send (<c>Bsync-Schema</c>).</param>
/// <param name="DocumentType">Source-generated JSON metadata for the document type.</param>
/// <param name="Json">The protocol messages' JSON metadata.</param>
public sealed record BsyncServerCollection<TDocument>(string Name, string SchemaId, JsonTypeInfo<TDocument> DocumentType, SyncJsonTypes<TDocument> Json)
    where TDocument : class, ISyncEntity
{
    /// <summary>Read authorization (pages skip unreadable documents; outcomes never reveal them).</summary>
    public Func<SyncCallContext, TDocument, bool>? CanRead { get; init; }

    /// <summary>Write authorization, checked before validation; a refusal is <c>forbidden</c>.</summary>
    public Func<SyncCallContext, PushOperation<TDocument>, TDocument?, bool>? CanWrite { get; init; }

    /// <summary>Application validation: an error code rejects the operation permanently.</summary>
    public Func<SyncCallContext, PushOperation<TDocument>, TDocument?, string?>? Validator { get; init; }

    /// <summary>A fingerprint of what the caller may see, bound into checkpoints (<c>scope-changed</c>).</summary>
    public Func<SyncCallContext, string>? ScopeFingerprint { get; init; }

    /// <summary>Read membership (ADR-015): who may read a document. Set together with <see cref="PrincipalKey"/>.</summary>
    public Func<TDocument, IEnumerable<string>>? Readers { get; init; }

    /// <summary>The caller's principal key for <see cref="Readers"/>.</summary>
    public Func<SyncCallContext, string?>? PrincipalKey { get; init; }

    /// <summary>Declarative sync rules (C1) instead of <see cref="Readers"/> and <see cref="PrincipalKey"/>.</summary>
    public SyncRules<TDocument>? Rules { get; init; }

    /// <summary>Authorization for writes that change a document's readers (A5).</summary>
    public Func<SyncCallContext, SyncReaderChange<TDocument>, bool>? CanChangeReaders { get; init; }

    /// <summary>Application logic in the authority's transaction (ADR-014, D8); not supported by the in-memory storage.</summary>
    public ISyncWriteHandler<TDocument>? WriteHandler { get; init; }
}

/// <summary>
/// Where a server keeps its feeds (D3). <c>UsePostgreSql</c> (Bsync.Server.PostgreSql), <c>UseSqlServer</c>
/// (Bsync.Server.SqlServer) and <see cref="BsyncServerBuilder.UseInMemory"/> provide one.
/// </summary>
public interface IBsyncServerStorage
{
    /// <summary>Creates (and, for a database, migrates) the authority of one collection, applying its hooks.</summary>
    Task<ISyncAuthority<TDocument>> CreateAuthorityAsync<TDocument>(IServiceProvider services, BsyncServerCollection<TDocument> collection, CancellationToken cancellationToken)
        where TDocument : class, ISyncEntity;
}

/// <summary>Receives each registered collection with its authority, for example to map its endpoints.</summary>
public interface IBsyncServerCollectionVisitor
{
    /// <summary>Called once per collection, in registration order.</summary>
    void Visit<TDocument>(BsyncServerCollection<TDocument> collection, ISyncAuthority<TDocument> authority)
        where TDocument : class, ISyncEntity;
}

/// <summary>The collections of <see cref="BsyncServerServiceCollectionExtensions.AddBsyncServer"/>, resolved from the container.</summary>
public sealed class BsyncServerCollections
{
    private readonly IReadOnlyList<IEntry> _entries;

    internal BsyncServerCollections(IReadOnlyList<IEntry> entries) => _entries = entries;

    /// <summary>The registered collection names.</summary>
    public IReadOnlyList<string> Names => [.. _entries.Select(e => e.Name)];

    /// <summary>The schema ids the collections accept, for <c>SupportedSchemas</c>.</summary>
    public IReadOnlySet<string> SchemaIds => _entries.Select(e => e.SchemaId).ToHashSet(StringComparer.Ordinal);

    /// <summary>Creates every authority (once) and passes each collection to <paramref name="visitor"/>.</summary>
    public void Visit(IServiceProvider services, IBsyncServerCollectionVisitor visitor)
    {
        ArgumentNullException.ThrowIfNull(services);
        ArgumentNullException.ThrowIfNull(visitor);
        foreach (var entry in _entries)
        {
            entry.Accept(services, visitor);
        }
    }

    internal interface IEntry
    {
        string Name { get; }

        string SchemaId { get; }

        object Authority(IServiceProvider services);

        void Accept(IServiceProvider services, IBsyncServerCollectionVisitor visitor);
    }

    internal sealed class Entry<TDocument>(BsyncServerCollection<TDocument> collection, Func<IBsyncServerStorage> storage) : IEntry
        where TDocument : class, ISyncEntity
    {
        private readonly Lock _gate = new();
        private ISyncAuthority<TDocument>? _authority;

        public string Name => collection.Name;

        public string SchemaId => collection.SchemaId;

        public ISyncAuthority<TDocument> Typed(IServiceProvider services)
        {
            lock (_gate)
            {
                // Created on first use, normally while the endpoints are mapped at startup, so schema errors stop the host.
                return _authority ??= storage().CreateAuthorityAsync(services, collection, CancellationToken.None).GetAwaiter().GetResult();
            }
        }

        public object Authority(IServiceProvider services) => Typed(services);

        public void Accept(IServiceProvider services, IBsyncServerCollectionVisitor visitor) => visitor.Visit(collection, Typed(services));
    }
}

/// <summary>
/// Builds a server's synchronized collections (D3): the storage and the collections, with their hooks. Map their
/// endpoints with <c>app.MapBsync(…)</c> (Bsync.Server.AspNetCore), which fails closed (A1).
/// </summary>
/// <example>
/// <code>
/// builder.Services.AddBsyncServer(bsync => bsync
///     .UsePostgreSql(dataSource)
///     .AddCollection&lt;Note&gt;("notes", NotesJson.Default));
/// …
/// app.MapBsync(http => http.User.FindFirst("tenant")?.Value);
/// </code>
/// </example>
public sealed class BsyncServerBuilder
{
    private readonly List<BsyncServerCollections.IEntry> _entries = [];

    internal BsyncServerBuilder(IServiceCollection services) => Services = services;

    /// <summary>The container the collections are registered in.</summary>
    public IServiceCollection Services { get; }

    /// <summary>The storage, set by <see cref="UseStorage"/> or an extension such as <c>UsePostgreSql</c>.</summary>
    public IBsyncServerStorage? Storage { get; private set; }

    /// <summary>Keeps feeds in <paramref name="storage"/>.</summary>
    public BsyncServerBuilder UseStorage(IBsyncServerStorage storage)
    {
        Storage = storage ?? throw new ArgumentNullException(nameof(storage));
        return this;
    }

    /// <summary>Keeps feeds in memory: for tests, samples and demos only (everything is lost on restart).</summary>
    public BsyncServerBuilder UseInMemory() => UseStorage(new InMemoryServerStorage());

    /// <summary>
    /// Adds a synchronized collection. <paramref name="json"/> must declare <typeparamref name="TDocument"/> and the four
    /// protocol types. <paramref name="schemaId"/> defaults to <c>"{name}-v1"</c>, as on the client builder.
    /// </summary>
    public BsyncServerBuilder AddCollection<TDocument>(
        string name,
        JsonSerializerContext json,
        string? schemaId = null,
        Func<BsyncServerCollection<TDocument>, BsyncServerCollection<TDocument>>? configure = null)
        where TDocument : class, ISyncEntity
    {
        ArgumentNullException.ThrowIfNull(json);
        if (!SyncIds.IsValid(name))
        {
            throw new ArgumentException("The collection name must be a valid identifier.", nameof(name));
        }

        if (_entries.Any(e => e.Name == name))
        {
            throw new ArgumentException($"The collection '{name}' is already registered.", nameof(name));
        }

        var documentType = json.GetTypeInfo(typeof(TDocument)) as JsonTypeInfo<TDocument>
            ?? throw new ArgumentException($"{json.GetType().Name} has no metadata for {typeof(TDocument).Name}.", nameof(json));
        var collection = new BsyncServerCollection<TDocument>(name, schemaId ?? name + "-v1", documentType, SyncJsonTypes<TDocument>.From(json));
        collection = configure is null ? collection : configure(collection);
        var entry = new BsyncServerCollections.Entry<TDocument>(collection, () => Storage ?? throw new InvalidOperationException("Choose a storage in AddBsyncServer."));
        _entries.Add(entry);

        // The collection's authority, for in-process callers (Blazor Server's AddServerSyncCollection, publishers).
        Services.AddSingleton(sp => entry.Typed(sp));
        Services.AddSingleton<ISyncRetentionTarget>(sp => entry.Typed(sp) as ISyncRetentionTarget ?? NoRetention.Instance);
        return this;
    }

    internal BsyncServerCollections Complete()
    {
        if (Storage is null)
        {
            throw new InvalidOperationException("Choose where feeds live in AddBsyncServer: UsePostgreSql, UseSqlServer or UseInMemory.");
        }

        return new BsyncServerCollections([.. _entries]);
    }

    private sealed class NoRetention : ISyncRetentionTarget
    {
        public static readonly NoRetention Instance = new();

        public Task<IReadOnlyDictionary<string, long>> GetFeedHeadsAsync(CancellationToken cancellationToken = default) =>
            Task.FromResult<IReadOnlyDictionary<string, long>>(new Dictionary<string, long>());

        public Task<int> PurgeTombstonesAsync(string scope, long throughVersion, CancellationToken cancellationToken = default) => Task.FromResult(0);

        public Task<int> PurgeReceiptsAsync(string scope, long throughVersion, CancellationToken cancellationToken = default) => Task.FromResult(0);
    }

    private sealed class InMemoryServerStorage : IBsyncServerStorage
    {
        public Task<ISyncAuthority<TDocument>> CreateAuthorityAsync<TDocument>(IServiceProvider services, BsyncServerCollection<TDocument> collection, CancellationToken cancellationToken)
            where TDocument : class, ISyncEntity
        {
            if (collection.WriteHandler is not null)
            {
                throw new NotSupportedException("The in-memory storage runs no write handler with side effects; use PostgreSQL or SQL Server.");
            }

            return Task.FromResult<ISyncAuthority<TDocument>>(new ScopedInMemory<TDocument>(collection));
        }
    }

    /// <summary>One in-memory server per scope, created on first use (tenants stay apart, as on a database).</summary>
    private sealed class ScopedInMemory<TDocument>(BsyncServerCollection<TDocument> collection) : ISyncAuthority<TDocument>, ISyncDocumentReader<TDocument>, ISyncCommitNotifier, ISyncAdministration
        where TDocument : class, ISyncEntity
    {
        private readonly System.Collections.Concurrent.ConcurrentDictionary<string, InMemorySyncServer<TDocument>> _scopes = new(StringComparer.Ordinal);

        public event Action<AuthorityCommit>? Committed;

        public AuthorityLimits Limits => Server("default").Limits;

        public string? HintPrincipal(SyncCallContext caller) => collection.PrincipalKey?.Invoke(caller);

        public string Epoch { get; } = "memory-" + Guid.NewGuid().ToString("N");

        public Task<IReadOnlyList<SyncFeedState>> GetFeedStatesAsync(CancellationToken cancellationToken = default) =>
            Task.FromResult<IReadOnlyList<SyncFeedState>>([.. _scopes.OrderBy(s => s.Key, StringComparer.Ordinal).Select(s => s.Value.FeedState(s.Key))]);

        public Task BeginNewEpochAsync(long versionFloor, CancellationToken cancellationToken = default) =>
            throw new NotSupportedException("The in-memory storage keeps no backups to restore; restart it instead.");

        public Task<PullResult<TDocument>> PullAsync(SyncCallContext context, PullRequest request, CancellationToken cancellationToken = default) =>
            Server(context.Scope).PullAsync(context, request, cancellationToken);

        public Task<PushResult<TDocument>> PushAsync(SyncCallContext context, PushRequest<TDocument> request, CancellationToken cancellationToken = default) =>
            Server(context.Scope).PushAsync(context, request, cancellationToken);

        public Task<StoredDocument<TDocument>?> GetAsync(SyncCallContext context, string id, CancellationToken cancellationToken = default) =>
            Server(context.Scope).GetAsync(context, id, cancellationToken);

        public Task<IReadOnlyList<StoredDocument<TDocument>>> ListAsync(SyncCallContext context, int limit, string? afterId = null, CancellationToken cancellationToken = default) =>
            Server(context.Scope).ListAsync(context, limit, afterId, cancellationToken);

        private InMemorySyncServer<TDocument> Server(string scope) => _scopes.GetOrAdd(scope, key =>
        {
            var server = new InMemorySyncServer<TDocument>(new InMemorySyncServerOptions<TDocument>
            {
                Cloner = DocumentCloner.Json(collection.DocumentType),
                Fingerprint = DocumentCloner.JsonFingerprint(collection.DocumentType),
                CanRead = collection.CanRead,
                CanWrite = collection.CanWrite,
                Validator = collection.Validator,
                ScopeFingerprint = collection.ScopeFingerprint,
                Readers = collection.Readers,
                PrincipalKey = collection.PrincipalKey,
                Rules = collection.Rules,
                CanChangeReaders = collection.CanChangeReaders,
            });
            server.Committed += commit => Committed?.Invoke(commit with { Scope = key });
            return server;
        });
    }
}

/// <summary>The one-call server registration (D3).</summary>
public static class BsyncServerServiceCollectionExtensions
{
    /// <summary>
    /// Registers the server's synchronized collections; map their endpoints with <c>app.MapBsync(resolveScope)</c>.
    /// Each collection's authority is also registered as <see cref="ISyncAuthority{TDocument}"/> and as a retention target.
    /// </summary>
    public static IServiceCollection AddBsyncServer(this IServiceCollection services, Action<BsyncServerBuilder> configure)
    {
        ArgumentNullException.ThrowIfNull(services);
        ArgumentNullException.ThrowIfNull(configure);
        var builder = new BsyncServerBuilder(services);
        configure(builder);
        services.AddSingleton(builder.Complete());
        return services;
    }
}
