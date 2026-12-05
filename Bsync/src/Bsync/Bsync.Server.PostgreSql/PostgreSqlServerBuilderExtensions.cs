using Npgsql;

namespace Bsync.Server.PostgreSql;

/// <summary>PostgreSQL feeds for <see cref="BsyncServerServiceCollectionExtensions.AddBsyncServer"/> (D3).</summary>
public static class PostgreSqlServerBuilderExtensions
{
    /// <summary>
    /// Keeps every collection's feeds in the database of <paramref name="dataSource"/> (tables <c>bs_*</c>, created or
    /// migrated at startup). <paramref name="configure"/> may adjust each collection's options, for example limits.
    /// </summary>
    public static BsyncServerBuilder UsePostgreSql(
        this BsyncServerBuilder builder,
        NpgsqlDataSource dataSource,
        Func<object, object>? configure = null)
    {
        ArgumentNullException.ThrowIfNull(builder);
        ArgumentNullException.ThrowIfNull(dataSource);
        return builder.UseStorage(new Storage(_ => dataSource, configure));
    }

    /// <summary>As <see cref="UsePostgreSql(BsyncServerBuilder, NpgsqlDataSource, Func{object, object}?)"/>, with the data source from the container.</summary>
    public static BsyncServerBuilder UsePostgreSql(this BsyncServerBuilder builder, Func<IServiceProvider, NpgsqlDataSource> dataSource)
    {
        ArgumentNullException.ThrowIfNull(builder);
        ArgumentNullException.ThrowIfNull(dataSource);
        return builder.UseStorage(new Storage(dataSource, null));
    }

    private sealed class Storage(Func<IServiceProvider, NpgsqlDataSource> dataSource, Func<object, object>? configure) : IBsyncServerStorage
    {
        public async Task<ISyncAuthority<TDocument>> CreateAuthorityAsync<TDocument>(IServiceProvider services, BsyncServerCollection<TDocument> collection, CancellationToken cancellationToken)
            where TDocument : class, ISyncEntity
        {
            var options = new PostgreSqlSyncAuthorityOptions<TDocument>
            {
                DataSource = dataSource(services),
                DocumentType = collection.DocumentType,
                Collection = collection.Name,
                CanRead = collection.CanRead,
                CanWrite = collection.CanWrite,
                Validator = collection.Validator,
                ScopeFingerprint = collection.ScopeFingerprint,
                Readers = collection.Readers,
                PrincipalKey = collection.PrincipalKey,
                Rules = collection.Rules,
                CanChangeReaders = collection.CanChangeReaders,
                WriteHandler = collection.WriteHandler,
            };
            return await PostgreSqlSyncAuthority<TDocument>.CreateAsync(
                configure?.Invoke(options) as PostgreSqlSyncAuthorityOptions<TDocument> ?? options,
                cancellationToken).ConfigureAwait(false);
        }
    }
}
