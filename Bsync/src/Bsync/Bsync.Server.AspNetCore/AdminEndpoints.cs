using System.Text.Json.Serialization;
using Bsync.Server;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Microsoft.Extensions.DependencyInjection;

namespace Bsync.Server.AspNetCore;

/// <summary>A collection's state in the admin API (O2).</summary>
/// <param name="Name">The collection name.</param>
/// <param name="Epoch">The authority's epoch, if it reports one.</param>
/// <param name="Feeds">The state of each scope's feed.</param>
public sealed record SyncAdminCollection(string Name, string? Epoch, IReadOnlyList<SyncFeedState> Feeds);

/// <summary>The body of <c>POST {prefix}/epoch</c> (O2).</summary>
/// <param name="VersionFloor">At or above every version the lost history may have issued.</param>
public sealed record SyncAdminEpochRequest(long VersionFloor);

/// <summary>
/// The operator API (O2): <c>GET {prefix}/collections</c> (feed heads, retention horizons, kept receipts per scope),
/// <c>POST {prefix}/epoch</c> (start a new epoch after a restore), <c>GET {prefix}/replicas/{replica}</c> (a replica's
/// acknowledgements) and <c>GET {prefix}/replicas?quietSince=…</c> (replicas that stopped syncing). It serves the
/// collections of <c>AddBsyncServer</c>. Every route requires an authenticated caller; put an operator policy on the
/// returned group (<c>.RequireAuthorization("operators")</c>), because the API reaches every tenant.
/// </summary>
public static class AdminEndpoints
{
    /// <summary>Maps the operator API under <paramref name="prefix"/>. <paramref name="audit"/> is the replica audit, if any.</summary>
    public static RouteGroupBuilder MapBsyncAdmin(this IEndpointRouteBuilder endpoints, ISyncReplicaAudit? audit = null, string prefix = "sync/admin")
    {
        ArgumentNullException.ThrowIfNull(endpoints);
        var collections = endpoints.ServiceProvider.GetService<BsyncServerCollections>()
            ?? throw new InvalidOperationException("Register the collections with services.AddBsyncServer(…) before calling MapBsyncAdmin.");
        var group = endpoints.MapGroup(prefix.Trim('/'));

        // RequestDelegate handlers (trim and AOT safe), each refusing anonymous callers itself.
        group.MapGet("collections", (RequestDelegate)(async http =>
        {
            if (!await AuthenticatedAsync(http))
            {
                return;
            }

            var visitor = new StateVisitor();
            collections.Visit(http.RequestServices, visitor);
            var states = new List<SyncAdminCollection>();
            foreach (var (name, administration) in visitor.Collections)
            {
                states.Add(administration is null
                    ? new SyncAdminCollection(name, null, [])
                    : new SyncAdminCollection(name, administration.Epoch, await administration.GetFeedStatesAsync(http.RequestAborted)));
            }

            await http.Response.WriteAsJsonAsync(states, AdminJson.Default.ListSyncAdminCollection, contentType: null, http.RequestAborted);
        }));

        group.MapPost("epoch", (RequestDelegate)(async http =>
        {
            if (!await AuthenticatedAsync(http))
            {
                return;
            }

            SyncAdminEpochRequest? request;
            try
            {
                request = await http.Request.ReadFromJsonAsync(AdminJson.Default.SyncAdminEpochRequest, http.RequestAborted);
            }
            catch (System.Text.Json.JsonException)
            {
                request = null;
            }

            if (request is null || request.VersionFloor < 0)
            {
                http.Response.StatusCode = StatusCodes.Status400BadRequest;
                return;
            }

            var visitor = new StateVisitor();
            collections.Visit(http.RequestServices, visitor);
            foreach (var (_, administration) in visitor.Collections)
            {
                if (administration is not null)
                {
                    await administration.BeginNewEpochAsync(request.VersionFloor, http.RequestAborted);
                }
            }

            http.Response.StatusCode = StatusCodes.Status204NoContent;
        }));

        group.MapGet("replicas/{replica}", (RequestDelegate)(async http =>
        {
            if (!await AuthenticatedAsync(http))
            {
                return;
            }

            if (audit is null)
            {
                http.Response.StatusCode = StatusCodes.Status404NotFound;
                return;
            }

            var replica = (string)http.Request.RouteValues["replica"]!;
            await http.Response.WriteAsJsonAsync(new List<ReplicaAcknowledgement>(await audit.GetAsync(replica, http.RequestAborted)), AdminJson.Default.ListReplicaAcknowledgement, contentType: null, http.RequestAborted);
        }));

        group.MapGet("replicas", (RequestDelegate)(async http =>
        {
            if (!await AuthenticatedAsync(http))
            {
                return;
            }

            if (audit is null || !DateTimeOffset.TryParse(http.Request.Query["quietSince"], System.Globalization.CultureInfo.InvariantCulture, System.Globalization.DateTimeStyles.AssumeUniversal, out var quietSince))
            {
                http.Response.StatusCode = audit is null ? StatusCodes.Status404NotFound : StatusCodes.Status400BadRequest;
                return;
            }

            var limit = int.TryParse(http.Request.Query["limit"], out var parsed) && parsed is > 0 and <= 1000 ? parsed : 100;
            await http.Response.WriteAsJsonAsync(new List<ReplicaAcknowledgement>(await audit.GetQuietAsync(quietSince, limit, http.RequestAborted)), AdminJson.Default.ListReplicaAcknowledgement, contentType: null, http.RequestAborted);
        }));
        return group;
    }

    private static Task<bool> AuthenticatedAsync(HttpContext http)
    {
        if (http.User.Identity?.IsAuthenticated == true)
        {
            return Task.FromResult(true);
        }

        http.Response.StatusCode = StatusCodes.Status401Unauthorized;
        return Task.FromResult(false);
    }

    private sealed class StateVisitor : IBsyncServerCollectionVisitor
    {
        public List<(string Name, ISyncAdministration? Administration)> Collections { get; } = [];

        public void Visit<TDocument>(BsyncServerCollection<TDocument> collection, ISyncAuthority<TDocument> authority)
            where TDocument : class, ISyncEntity =>
            Collections.Add((collection.Name, authority as ISyncAdministration));
    }
}

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase)]
[JsonSerializable(typeof(List<SyncAdminCollection>))]
[JsonSerializable(typeof(SyncAdminEpochRequest))]
[JsonSerializable(typeof(List<ReplicaAcknowledgement>))]
internal sealed partial class AdminJson : JsonSerializerContext;
