using System.Threading.Channels;
using Bsync.Clocks;
using Bsync.Protocol;
using Bsync.Server;
using Bsync.Server.AspNetCore;
using Bsync.Storage;
using Bsync.Tests.TestSupport;
using Bsync.Transport;
using Microsoft.AspNetCore.Authentication;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.TestHost;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Bsync.Tests.Http;

/// <summary>Task C2: one live connection per account carries the pages of all its collections.</summary>
public sealed class PageStreamTests
{
    private static readonly SyncEndpointOptions Options = new()
    {
        SupportedSchemas = new HashSet<string>([SyncTestHost.SchemaId], StringComparer.Ordinal),
        ResolveScope = http => http.User.FindFirst("tenant")?.Value,
    };

    private static readonly SyncCallContext Team = new(new System.Security.Claims.ClaimsPrincipal(), "team");

    private static InMemorySyncServer<Note> Server()
    {
        var options = NoteJson.ServerOptions(SystemPhysicalClock.Instance);
        return new InMemorySyncServer<Note>(new InMemorySyncServerOptions<Note>
        {
            Cloner = options.Cloner,
            Fingerprint = options.Fingerprint,
            PhysicalClock = options.PhysicalClock,
        });
    }

    private static PushRequest<Note> Create(string id) =>
        new([new PushOperation<Note>("op-" + id, id, null, new Note { Id = id, UpdatedAt = new HlcTimestamp(SystemPhysicalClock.Instance.NowMilliseconds(), 0, "s") })]);

    /// <summary>Counts requests by the last segment of their path.</summary>
    private sealed class CountingHandler(HttpMessageHandler inner) : DelegatingHandler(inner)
    {
        private readonly System.Collections.Concurrent.ConcurrentDictionary<string, int> _counts = new(StringComparer.Ordinal);

        public int this[string endpoint] => _counts.GetValueOrDefault(endpoint);

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            _counts.AddOrUpdate(request.RequestUri!.AbsolutePath.Split('/')[^1], 1, (_, n) => n + 1);
            return base.SendAsync(request, cancellationToken);
        }
    }

    [Fact(DisplayName = "C2: one stream carries the pages of every collection, and pulls after a commit need no request")]
    public async Task StreamCarriesPages()
    {
        var servers = new Dictionary<string, InMemorySyncServer<Note>> { ["notes"] = Server(), ["tasks"] = Server() };
        servers["notes"].Push(Team, Create("n1"));
        servers["tasks"].Push(Team, Create("t1"));
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseTestServer();
        builder.Logging.ClearProviders();
        builder.Services.AddAuthentication(TestAuthHandler.SchemeName).AddScheme<AuthenticationSchemeOptions, TestAuthHandler>(TestAuthHandler.SchemeName, null);
        builder.Services.AddAuthorization();
        await using var app = builder.Build();
        app.UseAuthentication();
        app.UseAuthorization();
        app.MapSyncCollections(Options, group =>
        {
            foreach (var (name, server) in servers)
            {
                group.Add(name, server, SyncTestHost.Json);
            }
        }).RequireAuthorization();
        await app.StartAsync();

        var counting = new CountingHandler(app.GetTestServer().CreateHandler());
        var http = new HttpClient(counting) { BaseAddress = app.GetTestServer().BaseAddress };
        http.DefaultRequestHeaders.Add(TestAuthHandler.UserHeader, "alice");
        http.DefaultRequestHeaders.Add(TestAuthHandler.TenantHeader, "team");
        var batch = new HttpPullBatch(http, SyncTestHost.SchemaId);
        var transports = servers.Keys.ToDictionary(name => name, name => new HttpSyncTransport<Note>(http, new HttpSyncTransportOptions { Collection = name, SchemaId = SyncTestHost.SchemaId, PullBatch = batch }, SyncTestHost.Json));
        var engines = transports.ToDictionary(t => t.Key, t => new SyncEngine<Note>(new InMemoryLocalStore<Note>(NoteJson.Clone), t.Value, new HybridLogicalClock($"n-{t.Key}"), NoteJson.Clone));
        foreach (var engine in engines.Values)
        {
            await engine.PullAsync();
        }

        // Listen as live sessions do; count the wake-ups per collection.
        using var stop = new CancellationTokenSource();
        var wakes = servers.Keys.ToDictionary(name => name, _ => Channel.CreateUnbounded<bool>());
        var listeners = transports.Select(t => Task.Run(async () =>
        {
            try
            {
                await foreach (var _ in t.Value.StreamAsync(Checkpoint.Start, stop.Token))
                {
                    wakes[t.Key].Writer.TryWrite(true);
                }
            }
            catch (OperationCanceledException)
            {
            }
        })).ToList();
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        foreach (var wake in wakes.Values)
        {
            await wake.Reader.ReadAsync(timeout.Token); // the pages sent on connect
        }

        var pullsBefore = counting["pull"];
        foreach (var engine in engines.Values)
        {
            await engine.PullAsync();
        }

        servers["notes"].Push(Team, Create("n2"));
        await wakes["notes"].Reader.ReadAsync(timeout.Token);
        await engines["notes"].PullAsync();

        Assert.NotNull(await engines["notes"].GetAsync("n2"));
        Assert.Equal(pullsBefore, counting["pull"]);
        Assert.Equal(1, counting["stream"]);
        Assert.Equal(1, batch.StreamRequests);
        Assert.True(batch.StreamedPages >= 3, $"{batch.StreamedPages} pulls were answered from the stream");
        await stop.CancelAsync();
        await Task.WhenAll(listeners);
    }

    [Fact(DisplayName = "C2: without the live stream (a single collection's routes), the transport keeps its own hint stream")]
    public async Task OlderServerKeepsHints()
    {
        var server = Server();
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseTestServer();
        builder.Logging.ClearProviders();
        builder.Services.AddAuthentication(TestAuthHandler.SchemeName).AddScheme<AuthenticationSchemeOptions, TestAuthHandler>(TestAuthHandler.SchemeName, null);
        builder.Services.AddAuthorization();
        await using var app = builder.Build();
        app.UseAuthentication();
        app.UseAuthorization();
        app.MapSyncCollection("notes", server, SyncTestHost.Json, Options).RequireAuthorization();
        await app.StartAsync();

        var counting = new CountingHandler(app.GetTestServer().CreateHandler());
        var http = new HttpClient(counting) { BaseAddress = app.GetTestServer().BaseAddress };
        http.DefaultRequestHeaders.Add(TestAuthHandler.UserHeader, "alice");
        http.DefaultRequestHeaders.Add(TestAuthHandler.TenantHeader, "team");
        var batch = new HttpPullBatch(http, SyncTestHost.SchemaId);
        var transport = new HttpSyncTransport<Note>(http, new HttpSyncTransportOptions { Collection = "notes", SchemaId = SyncTestHost.SchemaId, PullBatch = batch }, SyncTestHost.Json);
        await new SyncEngine<Note>(new InMemoryLocalStore<Note>(NoteJson.Clone), transport, new HybridLogicalClock("n"), NoteJson.Clone).PullAsync();

        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        await using var events = transport.StreamAsync(Checkpoint.Start, timeout.Token).GetAsyncEnumerator();
        Assert.True(await events.MoveNextAsync());

        Assert.Equal(1, counting["hints"]);
        Assert.Equal(0, counting["stream"]);
    }
}
