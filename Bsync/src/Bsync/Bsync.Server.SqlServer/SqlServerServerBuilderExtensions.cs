namespace Bsync.Server.SqlServer;

/// <summary>SQL Server feeds for <see cref="BsyncServerServiceCollectionExtensions.AddBsyncServer"/> (D3).</summary>
public static class SqlServerServerBuilderExtensions
{
    /// <summary>
    /// Keeps every collection's feeds in the application's SQL Server database (schema <paramref name="schema"/>,
    /// created or migrated at startup). <paramref name="configure"/> may adjust each collection's options (it receives and
    /// returns a <c>SqlServerSyncAuthorityOptions&lt;T&gt;</c>), for example limits or timeouts.
    /// </summary>
    public static BsyncServerBuilder UseSqlServer(
        this BsyncServerBuilder builder,
        string connectionString,
        string schema = "bsync",
        Func<object, object>? configure = null)
    {
        ArgumentNullException.ThrowIfNull(builder);
        ArgumentException.ThrowIfNullOrEmpty(connectionString);
        return builder.UseStorage(new Storage(connectionString, schema, configure));
    }

    private sealed class Storage(string connectionString, string schema, Func<object, object>? configure) : IBsyncServerStorage
    {
        public async Task<ISyncAuthority<TDocument>> CreateAuthorityAsync<TDocument>(IServiceProvider services, BsyncServerCollection<TDocument> collection, CancellationToken cancellationToken)
            where TDocument : class, ISyncEntity
        {
            var options = new SqlServerSyncAuthorityOptions<TDocument>
            {
                ConnectionString = connectionString,
                Schema = schema,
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
            return await SqlServerSyncAuthority<TDocument>.CreateAsync(
                configure?.Invoke(options) as SqlServerSyncAuthorityOptions<TDocument> ?? options,
                cancellationToken).ConfigureAwait(false);
        }
    }
}
