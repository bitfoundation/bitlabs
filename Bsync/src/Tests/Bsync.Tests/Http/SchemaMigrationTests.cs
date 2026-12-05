using System.Text;
using System.Text.Json.Nodes;
using Bsync.Clocks;
using Bsync.Documents;
using Bsync.Protocol;
using Bsync.Server;
using Bsync.Server.AspNetCore;
using Bsync.Tests.TestSupport;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.TestHost;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Bsync.Tests.Http;

/// <summary>
/// C5, I17: a server whose documents moved to a newer schema serves clients of the older one through a migration: they
/// read documents in their shape, and their writes keep the members they do not know.
/// </summary>
public sealed class SchemaMigrationTests
{
    // v1 notes had a Title only; v2 adds Body, which a v1 client neither sees nor sends.
    private static readonly SyncSchemaMigrations History = new("notes-v2",
    [
        SyncSchemaMigration.KeepingUnknown("notes-v1", "notes-v2", down: document => document.Remove("Body")),
    ]);

    private static async Task<(WebApplication App, InMemorySyncServer<Note> Server)> StartAsync()
    {
        var server = new InMemorySyncServer<Note>(NoteJson.ServerOptions(SystemPhysicalClock.Instance));
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseTestServer();
        builder.Logging.ClearProviders();
        var app = builder.Build();
        app.MapSyncCollection("notes", server, SyncTestHost.Json, new SyncEndpointOptions
        {
            SupportedSchemas = new HashSet<string>(["notes-v2"], StringComparer.Ordinal),
            Migrations = [History],
            ResolveScope = SyncEndpointOptions.SharedScope(),
            AllowAnonymous = true,
        });
        await app.StartAsync();
        return (app, server);
    }

    private static HttpClient Client(WebApplication app, string schema)
    {
        var client = app.GetTestServer().CreateClient();
        client.DefaultRequestHeaders.Add("Bsync-Protocol", "1");
        client.DefaultRequestHeaders.Add("Bsync-Schema", schema);
        return client;
    }

    private static async Task<JsonNode> PostAsync(HttpClient client, string path, string body)
    {
        var response = await client.PostAsync($"sync/collections/notes/{path}", new StringContent(body, Encoding.UTF8, "application/json"));
        Assert.True(response.IsSuccessStatusCode, await response.Content.ReadAsStringAsync());
        return JsonNode.Parse(await response.Content.ReadAsStringAsync())!;
    }

    [Fact(DisplayName = "C5 I17: an older client reads documents without newer members and cannot erase them when it writes")]
    public async Task OlderClientKeepsNewerMembers()
    {
        var (app, server) = await StartAsync();
        await using var _ = app;
        var now = SystemPhysicalClock.Instance.NowMilliseconds();
        var stamp = new HlcTimestamp(now, 0, "v2").Encode();
        await PostAsync(Client(app, "notes-v2"), "push", $$$"""{"operations":[{"operationId":"o1","documentId":"n1","baseVersion":null,"document":{"Id":"n1","UpdatedAt":"{{{stamp}}}","Deleted":false,"Title":"plan","Body":"secret details"}}]}""");

        var v1 = Client(app, "notes-v1");
        var pulled = await PostAsync(v1, "pull", """{"checkpoint":null,"limit":10}""");
        var seen = pulled["changes"]![0]!["document"]!.AsObject();
        var version = pulled["changes"]![0]!["version"]!.ToJsonString(); // as the server wrote it
        var later = new HlcTimestamp(now, 1, "v1").Encode();
        var pushed = await PostAsync(v1, "push", $$$"""{"operations":[{"operationId":"o2","documentId":"n1","baseVersion":{{{version}}},"document":{"Id":"n1","UpdatedAt":"{{{later}}}","Deleted":false,"Title":"plan, revised"}}]}""");

        Assert.False(seen.ContainsKey("Body")); // the older shape
        Assert.Equal("plan", seen["Title"]!.GetValue<string>());
        Assert.Equal("Accepted", pushed["outcomes"]![0]!["kind"]!.ToString(), ignoreCase: true);
        Assert.False(pushed["outcomes"]![0]!["document"]!.AsObject().ContainsKey("Body"));
        var stored = server.Snapshot().Single(n => n.Id == "n1");
        Assert.Equal(("plan, revised", "secret details"), (stored.Title, stored.Body)); // the v2 member survived the v1 write
    }

    [Fact(DisplayName = "C5: a schema history must lead every step to the current schema")]
    public void BrokenHistoryIsRefused()
    {
        Assert.Throws<ArgumentException>(() => new SyncSchemaMigrations("v3", [SyncSchemaMigration.KeepingUnknown("v1", "v2")]));
        Assert.Equal(["notes-v1", "notes-v2"], History.Schemas.Order(StringComparer.Ordinal));
        Assert.True(History.NeedsProjection("notes-v1"));
        Assert.False(History.NeedsProjection("notes-v2"));
    }
}
