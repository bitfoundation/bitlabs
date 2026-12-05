using System.Data.Common;
using System.Diagnostics.CodeAnalysis;
using System.Globalization;
using System.Reflection;
using Bsync.Protocol;
using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Metadata;
using Microsoft.EntityFrameworkCore.Storage;

namespace Bsync.Server.EntityFrameworkCore;

/// <summary>
/// Maps an Entity Framework Core entity set to a sync collection (D9). The entity's primary key (one property: string,
/// <see cref="Guid"/> as 32 hexadecimal digits, or a number) is the document id. Members are copied by name between the
/// document and the entity's mapped properties as the EF model describes them; <see cref="ToDocument"/> and
/// <see cref="Apply"/> replace that copy where the shapes differ. A deleted document removes the row.
/// </summary>
/// <typeparam name="TDocument">The synchronized document type.</typeparam>
/// <typeparam name="TEntity">The EF entity type.</typeparam>
public sealed class SyncEntitySet<
    [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TDocument,
    [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TEntity>
    where TDocument : class, ISyncEntity, new()
    where TEntity : class, new()
{
    private readonly Lock _gate = new();
    private Mapping? _mapping;

    /// <summary>The scope a row belongs to (for example its tenant column).</summary>
    public required Func<TEntity, string> ScopeOf { get; init; }

    /// <summary>Sets the scope of a row that a replica creates (for example its tenant column). Default: none.</summary>
    public Action<TEntity, string>? AssignScope { get; init; }

    /// <summary>Builds the document of a row. Default: same-named members, as mapped by the EF model.</summary>
    public Func<TEntity, TDocument>? ToDocument { get; init; }

    /// <summary>Writes a document into a row. Default: same-named members, except keys and store-generated values.</summary>
    public Action<TDocument, TEntity>? Apply { get; init; }

    /// <summary>The document of <paramref name="entity"/>, as published.</summary>
    public TDocument Document(DbContext context, TEntity entity)
    {
        ArgumentNullException.ThrowIfNull(context);
        ArgumentNullException.ThrowIfNull(entity);
        var mapping = Map(context.Model);
        var document = ToDocument?.Invoke(entity) ?? mapping.ToDocument(entity);
        document.Id = mapping.IdOf(entity);
        return document;
    }

    internal Mapping Map(IModel model)
    {
        lock (_gate)
        {
            return _mapping is { } known && ReferenceEquals(known.Model, model) ? known : _mapping = new Mapping(model);
        }
    }

    internal void Write(DbContext context, TDocument document, TEntity entity)
    {
        if (Apply is { } apply)
        {
            apply(document, entity);
        }
        else
        {
            Map(context.Model).Apply(document, entity);
        }
    }

    /// <summary>The EF model of the entity, read once per model.</summary>
    internal sealed class Mapping
    {
        private static readonly HashSet<string> EnvelopeMembers = new(StringComparer.Ordinal) { nameof(ISyncEntity.Id), nameof(ISyncEntity.UpdatedAt), nameof(ISyncEntity.Deleted) };
        private readonly PropertyInfo _key;
        private readonly (PropertyInfo Document, PropertyInfo Entity, bool Writable)[] _members;

        public Mapping(IModel model)
        {
            Model = model;
            var type = model.FindEntityType(typeof(TEntity)) ?? throw new InvalidOperationException($"{typeof(TEntity).Name} is not an entity of this DbContext.");
            var key = type.FindPrimaryKey() is { Properties: [{ PropertyInfo: { } keyInfo }] } ? keyInfo
                : throw new InvalidOperationException($"{typeof(TEntity).Name} needs a primary key of one mapped property to be a sync collection.");
            _key = key;
            var documentMembers = typeof(TDocument).GetProperties(BindingFlags.Public | BindingFlags.Instance)
                .Where(p => p.CanRead && p.CanWrite && p.GetIndexParameters().Length == 0 && !EnvelopeMembers.Contains(p.Name))
                .ToDictionary(p => p.Name, StringComparer.Ordinal);
            _members = [.. type.GetProperties()
                .Where(p => p.PropertyInfo is { CanRead: true, CanWrite: true } && !p.IsPrimaryKey() && documentMembers.TryGetValue(p.Name, out var member) && member.PropertyType == p.ClrType)
                .Select(p => (documentMembers[p.Name], p.PropertyInfo!, p.ValueGenerated is ValueGenerated.Never or ValueGenerated.OnAdd && !p.IsConcurrencyToken))];
        }

        public IModel Model { get; }

        public string IdOf(TEntity entity) => _key.GetValue(entity) switch
        {
            string text => text,
            Guid guid => guid.ToString("N"),
            IFormattable value => value.ToString(null, CultureInfo.InvariantCulture),
            var other => other?.ToString() ?? throw new InvalidOperationException("The entity has no key."),
        };

        public object KeyOf(string id) =>
            _key.PropertyType == typeof(string) ? id
            : _key.PropertyType == typeof(Guid) ? Guid.Parse(id)
            : Convert.ChangeType(id, _key.PropertyType, CultureInfo.InvariantCulture);

        public void SetKey(TEntity entity, string id) => _key.SetValue(entity, KeyOf(id));

        public TDocument ToDocument(TEntity entity)
        {
            var document = new TDocument();
            foreach (var (member, property, _) in _members)
            {
                member.SetValue(document, property.GetValue(entity));
            }

            return document;
        }

        public void Apply(TDocument document, TEntity entity)
        {
            foreach (var (member, property, writable) in _members)
            {
                if (writable)
                {
                    property.SetValue(entity, member.GetValue(document));
                }
            }
        }
    }
}

/// <summary>
/// Applies replicated writes to an EF entity set in the authority's transaction (D9; ADR-014): a new document adds a row
/// in the caller's scope, a changed one updates it, a deleted one removes it, and the outcome, the feed and the row commit
/// together. Works with the PostgreSQL and SQL Server authorities, whose writes carry their connection and transaction.
/// </summary>
/// <typeparam name="TDocument">The synchronized document type.</typeparam>
/// <typeparam name="TEntity">The EF entity type.</typeparam>
/// <typeparam name="TContext">The application's DbContext.</typeparam>
/// <param name="createContext">Creates a context on the authority's open connection, for example
/// <c>connection =&gt; new AppDb(new DbContextOptionsBuilder&lt;AppDb&gt;().UseNpgsql(connection).Options)</c>.</param>
/// <param name="set">The mapping.</param>
public sealed class EntityFrameworkWriteHandler<
    [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TDocument,
    [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TEntity,
    TContext>(Func<DbConnection, TContext> createContext, SyncEntitySet<TDocument, TEntity> set) : ISyncWriteHandler<TDocument>
    where TDocument : class, ISyncEntity, new()
    where TEntity : class, new()
    where TContext : DbContext
{
    /// <inheritdoc />
    public async ValueTask<SyncWriteDecision<TDocument>> HandleAsync(SyncWriteContext<TDocument> write, CancellationToken cancellationToken)
    {
        ArgumentNullException.ThrowIfNull(write);
        if (write.Connection is null || write.Transaction is null)
        {
            throw new InvalidOperationException("The EF Core write handler needs an authority with a database (PostgreSQL or SQL Server).");
        }

        await using var context = createContext(write.Connection);
        await context.Database.UseTransactionAsync(write.Transaction, cancellationToken).ConfigureAwait(false);
        var mapping = set.Map(context.Model);
        var document = write.Submitted;
        var entity = await context.Set<TEntity>().FindAsync([mapping.KeyOf(document.Id)], cancellationToken).ConfigureAwait(false);
        if (entity is not null && !string.Equals(set.ScopeOf(entity), write.Caller.Scope, StringComparison.Ordinal))
        {
            // Rows are keyed by id alone; documents of another scope must not be touched.
            return SyncWriteDecision<TDocument>.Reject(PushErrorCodes.Forbidden, "The id belongs to another scope.");
        }

        if (document.Deleted)
        {
            if (entity is not null)
            {
                context.Remove(entity);
            }
        }
        else if (entity is null)
        {
            entity = new TEntity();
            mapping.SetKey(entity, document.Id);
            set.AssignScope?.Invoke(entity, write.Caller.Scope);
            set.Write(context, document, entity);
            context.Add(entity);
        }
        else
        {
            set.Write(context, document, entity);
        }

        await context.SaveChangesAsync(cancellationToken).ConfigureAwait(false);
        return SyncWriteDecision<TDocument>.Accept(document);
    }
}

/// <summary>An entity set whose changes <c>SaveChangesAndPublishAsync</c> publishes (D9).</summary>
public abstract class SyncProjection
{
    private protected SyncProjection()
    {
    }

    /// <summary>Publishes the changes of <paramref name="set"/>'s rows through <paramref name="publisher"/> (the authority).</summary>
    public static SyncProjection For<
        [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TDocument,
        [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TEntity>(
        SyncEntitySet<TDocument, TEntity> set, ISyncPublisher<TDocument> publisher)
        where TDocument : class, ISyncEntity, new()
        where TEntity : class, new()
    {
        ArgumentNullException.ThrowIfNull(set);
        ArgumentNullException.ThrowIfNull(publisher);
        return new Typed<TDocument, TEntity>(set, publisher);
    }

    /// <summary>Notes the pending changes before saving; the returned steps publish them after saving.</summary>
    internal abstract List<Func<DbContext, DbTransaction, CancellationToken, Task>> Capture(DbContext context);

    private sealed class Typed<
        [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TDocument,
        [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TEntity>(
        SyncEntitySet<TDocument, TEntity> set, ISyncPublisher<TDocument> publisher) : SyncProjection
        where TDocument : class, ISyncEntity, new()
        where TEntity : class, new()
    {
        internal override List<Func<DbContext, DbTransaction, CancellationToken, Task>> Capture(DbContext context)
        {
            var mapping = set.Map(context.Model);
            var steps = new List<Func<DbContext, DbTransaction, CancellationToken, Task>>();
            foreach (var entry in context.ChangeTracker.Entries<TEntity>())
            {
                var entity = entry.Entity;
                switch (entry.State)
                {
                    case EntityState.Deleted:
                        var (scope, id) = (set.ScopeOf(entity), mapping.IdOf(entity));
                        steps.Add((_, transaction, cancellationToken) => publisher.DeleteAsync(scope, id, transaction, cancellationToken));
                        break;
                    case EntityState.Added or EntityState.Modified:
                        // Read after saving, so store-generated values are included.
                        steps.Add((db, transaction, cancellationToken) => publisher.UpsertAsync(set.ScopeOf(entity), set.Document(db, entity), transaction, cancellationToken));
                        break;
                }
            }

            return steps;
        }
    }
}

/// <summary>Saving and publishing in one transaction (D9).</summary>
public static class SyncDbContextExtensions
{
    /// <summary>
    /// Saves the context and publishes the added, changed and deleted rows of <paramref name="projections"/> to their
    /// sync feeds in the same transaction (the current one, or one started and committed here), so replicas see the
    /// application's own changes. Rows are published in their scope as of saving; to move a row to another scope, delete
    /// and add it. With a retrying execution strategy, call this inside <c>CreateExecutionStrategy().ExecuteAsync</c>.
    /// </summary>
    public static async Task<int> SaveChangesAndPublishAsync(this DbContext context, IEnumerable<SyncProjection> projections, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(context);
        ArgumentNullException.ThrowIfNull(projections);
        var steps = projections.SelectMany(p => p.Capture(context)).ToList();
        var own = context.Database.CurrentTransaction is null
            ? await context.Database.BeginTransactionAsync(cancellationToken).ConfigureAwait(false)
            : null;
        try
        {
            var saved = await context.SaveChangesAsync(cancellationToken).ConfigureAwait(false);
            var transaction = context.Database.CurrentTransaction!.GetDbTransaction();
            foreach (var step in steps)
            {
                await step(context, transaction, cancellationToken).ConfigureAwait(false);
            }

            if (own is not null)
            {
                await own.CommitAsync(cancellationToken).ConfigureAwait(false);
            }

            return saved;
        }
        finally
        {
            if (own is not null)
            {
                await own.DisposeAsync().ConfigureAwait(false);
            }
        }
    }

    /// <summary>Saves and publishes one projection; see <see cref="SaveChangesAndPublishAsync(DbContext, IEnumerable{SyncProjection}, CancellationToken)"/>.</summary>
    public static Task<int> SaveChangesAndPublishAsync(this DbContext context, SyncProjection projection, CancellationToken cancellationToken = default) =>
        context.SaveChangesAndPublishAsync([projection], cancellationToken);
}

/// <summary>Builder support for EF Core collections (D9).</summary>
public static class EntityFrameworkCollectionExtensions
{
    /// <summary>
    /// Applies the collection's replicated writes to an EF entity set (<see cref="EntityFrameworkWriteHandler{TDocument, TEntity, TContext}"/>):
    /// <c>AddCollection&lt;Order&gt;("orders", json, configure: c =&gt; c.WithEntityFramework(connection =&gt; new AppDb(…), orders))</c>.
    /// </summary>
    public static BsyncServerCollection<TDocument> WithEntityFramework<
        [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TDocument,
        [DynamicallyAccessedMembers(DynamicallyAccessedMemberTypes.PublicProperties | DynamicallyAccessedMemberTypes.PublicParameterlessConstructor)] TEntity,
        TContext>(this BsyncServerCollection<TDocument> collection, Func<DbConnection, TContext> createContext, SyncEntitySet<TDocument, TEntity> set)
        where TDocument : class, ISyncEntity, new()
        where TEntity : class, new()
        where TContext : DbContext
    {
        ArgumentNullException.ThrowIfNull(collection);
        return collection with { WriteHandler = new EntityFrameworkWriteHandler<TDocument, TEntity, TContext>(createContext, set) };
    }
}
