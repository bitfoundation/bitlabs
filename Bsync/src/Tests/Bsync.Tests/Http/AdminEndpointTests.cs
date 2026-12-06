using System.Net;
using System.Text.Json;
using Bsync.Clocks;
using Bsync.Protocol;
using Bsync.Server;
using Bsync.Server.AspNetCore;
using Bsync.Tests.TestSupport;
using Microsoft.AspNetCore.Authentication;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.TestHost;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Bsync.Tests.Http;

/// <summary>O2: the operator API shows each collection's feeds per scope and lists replicas that stopped syncing.</summary>
public sealed class AdminEndpointTests
{
    [Fact(DisplayName = "O2: the admin API reports feed heads, horizons and kept receipts per scope, lists quiet replicas, and refuses anonymous callers")]
    public async Task AdminApi()
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseTestServer();
        builder.Logging.ClearProviders();
        builder.Services.AddAuthentication(TestAuthHandler.SchemeName).AddScheme<AuthenticationSchemeOptions, TestAuthHandler>(TestAuthHandler.SchemeName, null);
        builder.Services.AddAuthorization();
        builder.Services.AddBsyncServer(bsync => bsync.UseInMemory().AddCollection<Note>("notes", NoteJsonContext.Default, configure: notes => notes with
        {
            Validator = (_, operation, _) => operation.Document.Title == "bad" ? "refused" : null,
        }));
        var audit = new InMemorySyncReplicaAudit();
        await audit.RecordAsync(new ReplicaAcknowledgement("tablet", "alice", "notes", "team-1", "c1", DateTimeOffset.UtcNow.AddDays(-30)));
        await audit.RecordAsync(new ReplicaAcknowledgement("phone", "bob", "notes", "team-1", "c2", DateTimeOffset.UtcNow));
        await using var app = builder.Build();
        app.UseAuthentication();
        app.UseAuthorization();
        app.MapBsync(http => http.User.FindFirst("tenant")?.Value);
        app.MapBsyncAdmin(audit);
        await app.StartAsync();

        var authority = app.Services.GetRequiredService<ISyncAuthority<Note>>();
        var stamp = new HlcTimestamp(SystemPhysicalClock.Instance.NowMilliseconds(), 0, "n");
        foreach (var (scope, id, title) in new[] { ("team-1", "a", "good"), ("team-1", "b", "bad"), ("team-2", "c", "good") })
        {
            await authority.PushAsync(new SyncCallContext(new(), scope), new PushRequest<Note>([new PushOperation<Note>("op-" + id, id, null, new Note { Id = id, Title = title, UpdatedAt = stamp })]));
        }

        var operator_ = app.GetTestServer().CreateClient();
        operator_.DefaultRequestHeaders.Add(TestAuthHandler.UserHeader, "operator");
        operator_.DefaultRequestHeaders.Add(TestAuthHandler.TenantHeader, "ops");
        using var collections = JsonDocument.Parse(await operator_.GetStringAsync("sync/admin/collections"));
        var quiet = JsonDocument.Parse(await operator_.GetStringAsync($"sync/admin/replicas?quietSince={Uri.EscapeDataString(DateTimeOffset.UtcNow.AddDays(-7).ToString("O"))}"));
        var anonymous = await app.GetTestServer().CreateClient().GetAsync("sync/admin/collections");

        var notes = collections.RootElement.EnumerateArray().Single();
        Assert.Equal("notes", notes.GetProperty("name").GetString());
        var feeds = notes.GetProperty("feeds").EnumerateArray().ToDictionary(f => f.GetProperty("scope").GetString()!);
        Assert.Equal((1L, 1L), (feeds["team-1"].GetProperty("accepted").GetInt64(), feeds["team-1"].GetProperty("rejections").GetInt64()));
        Assert.Equal(1L, feeds["team-2"].GetProperty("head").GetInt64());
        Assert.Equal(["tablet"], quiet.RootElement.EnumerateArray().Select(a => a.GetProperty("replica").GetString()));
        Assert.Equal(HttpStatusCode.Unauthorized, anonymous.StatusCode);
    }
}
