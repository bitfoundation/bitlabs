using Bsync.Protocol;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Microsoft.Extensions.DependencyInjection;

namespace Bsync.Server.AspNetCore;

/// <summary>Maps the collections of <see cref="BsyncServerServiceCollectionExtensions.AddBsyncServer"/> (D3).</summary>
public static class BsyncEndpointRouteBuilderExtensions
{
    /// <summary>
    /// Maps every collection registered with <c>AddBsyncServer</c> under <paramref name="prefix"/> (one group: shared
    /// hints and batched pulls), accepting their schema ids. Fails closed (A1): <paramref name="resolveScope"/> derives
    /// the caller's scope from the authenticated request (return <see langword="null"/> to refuse), and anonymous callers
    /// get <c>401</c> unless <paramref name="allowAnonymous"/>.
    /// </summary>
    /// <returns>The route group, for an authorization policy, CORS or rate limiting.</returns>
    public static RouteGroupBuilder MapBsync(
        this IEndpointRouteBuilder endpoints,
        Func<HttpContext, string?> resolveScope,
        bool allowAnonymous = false,
        string prefix = "sync")
    {
        ArgumentNullException.ThrowIfNull(resolveScope);
        return endpoints.MapBsync(schemas => new SyncEndpointOptions { SupportedSchemas = schemas, ResolveScope = resolveScope, AllowAnonymous = allowAnonymous }, prefix);
    }

    /// <summary>
    /// Maps every collection registered with <c>AddBsyncServer</c> with options built by <paramref name="options"/>,
    /// which receives the schema ids the collections accept (pass them as <see cref="SyncEndpointOptions.SupportedSchemas"/>,
    /// with older ones you still serve).
    /// </summary>
    public static RouteGroupBuilder MapBsync(this IEndpointRouteBuilder endpoints, Func<IReadOnlySet<string>, SyncEndpointOptions> options, string prefix = "sync")
    {
        ArgumentNullException.ThrowIfNull(endpoints);
        ArgumentNullException.ThrowIfNull(options);
        var collections = endpoints.ServiceProvider.GetService<BsyncServerCollections>()
            ?? throw new InvalidOperationException("Register the collections with services.AddBsyncServer(…) before calling MapBsync.");
        return endpoints.MapSyncCollections(
            options(collections.SchemaIds),
            group => collections.Visit(endpoints.ServiceProvider, new GroupVisitor(group)),
            prefix);
    }

    private sealed class GroupVisitor(SyncCollectionGroupBuilder group) : IBsyncServerCollectionVisitor
    {
        public void Visit<TDocument>(BsyncServerCollection<TDocument> collection, ISyncAuthority<TDocument> authority)
            where TDocument : class, ISyncEntity =>
            group.Add(collection.Name, authority, collection.Json);
    }
}
