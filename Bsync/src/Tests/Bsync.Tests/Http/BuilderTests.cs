using Bsync.Client;
using Bsync.Server;
using Bsync.Server.AspNetCore;
using Bsync.Tests.TestSupport;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.TestHost;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Bsync.Tests.Http;

/// <summary>
/// D2, D3: one builder per side. A server registers storage and collections with <c>AddBsyncServer</c> and maps them
/// with <c>MapBsync</c> (fail-closed); a client registers server, storage and collections with <c>AddBsync</c>.
/// </summary>
public sealed class BuilderTests
{
    private static async Task<WebApplication> ServerAsync(bool allowAnonymous)
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseTestServer();
        builder.Logging.ClearProviders();
        builder.Services.AddBsyncServer(bsync => bsync
            .UseInMemory()
            .AddCollection<Note>("notes", NoteJsonContext.Default, configure: notes => notes with
            {
                Validator = (_, operation, _) => operation.Document.Title == "bad" ? "title-refused" : null,
            }));
        var app = builder.Build();
        app.MapBsync(_ => "tenant", allowAnonymous);
        await app.StartAsync();
        return app;
    }

    [Fact(DisplayName = "D2 D3: a client built with AddBsync replicates with a server built with AddBsyncServer and MapBsync")]
    public async Task BuildersReplicate()
    {
        await using var server = await ServerAsync(allowAnonymous: true);
        var services = new ServiceCollection();
        services.AddLogging();
        services.AddBsync(bsync => bsync
            .UseHttp(server.GetTestServer().BaseAddress, _ => server.GetTestServer().CreateClient())
            .UseInMemory()
            .AddCollection<Note>("notes", NoteJsonContext.Default, configure: options => options with { Interval = TimeSpan.FromHours(1) }));
        await using var provider = services.BuildServiceProvider();
        var notes = provider.GetRequiredService<ISyncCollection<Note>>();

        var saved = await notes.SaveAsync(new Note { Id = "n1", Title = "hello" });
        var refused = await notes.SaveAsync(new Note { Id = "n2", Title = "bad" });
        var session = provider.GetRequiredService<SyncSession<Note>>();
        for (var attempt = 0; attempt < 250 && (session.Status.Pending > 0 || session.Status.Rejected == 0); attempt++)
        {
            await Task.Delay(20);
        }

        var authority = server.Services.GetRequiredService<ISyncAuthority<Note>>();
        var stored = await ((ISyncDocumentReader<Note>)authority).GetAsync(new SyncCallContext(new(), "tenant"), "n1");
        Assert.Equal("hello", stored!.Document.Title);
        Assert.Equal(1, session.Status.Rejected); // the server's validator, configured through the builder
        Assert.Equal(SyncConfirmation.SavedLocally, saved.Confirmation);
        Assert.Equal(SyncConfirmation.SavedLocally, refused.Confirmation);
    }

    [Fact(DisplayName = "D3 A1: MapBsync fails closed: anonymous callers get 401 unless allowed")]
    public async Task MapBsyncFailsClosed()
    {
        await using var server = await ServerAsync(allowAnonymous: false);
        var client = server.GetTestServer().CreateClient();
        client.DefaultRequestHeaders.Add("Bsync-Protocol", "1");
        client.DefaultRequestHeaders.Add("Bsync-Schema", BsyncClientBuilder.DefaultSchemaId("notes"));

        var response = await client.PostAsync("sync/collections/notes/pull", new StringContent("""{"checkpoint":null,"limit":10}""", System.Text.Encoding.UTF8, "application/json"));

        Assert.Equal(System.Net.HttpStatusCode.Unauthorized, response.StatusCode);
    }

    [Fact(DisplayName = "D6 D2: registering a local replica in an ASP.NET Core server project fails at registration")]
    public void LocalReplicaRefusedOnServer()
    {
        var services = WebApplication.CreateSlimBuilder().Services;

        var error = Assert.Throws<InvalidOperationException>(() => services.AddBsync(b => b
            .UseHttp(new Uri("http://localhost/"))
            .UseInMemory()
            .AddCollection<Note>("notes", NoteJsonContext.Default)));

        Assert.Contains("AddServerSyncCollection", error.Message);
    }

    [Fact(DisplayName = "D2: AddBsync without a server or a storage fails at registration, naming what is missing")]
    public void MissingPiecesFailEarly()
    {
        var noServer = Assert.Throws<InvalidOperationException>(() => new ServiceCollection().AddBsync(b => b.UseInMemory().AddCollection<Note>("notes", NoteJsonContext.Default)));
        var noStorage = Assert.Throws<InvalidOperationException>(() => new ServiceCollection().AddBsync(b => b.UseHttp(new Uri("http://localhost/")).AddCollection<Note>("notes", NoteJsonContext.Default)));

        Assert.Contains("UseHttp", noServer.Message);
        Assert.Contains("UseIndexedDb", noStorage.Message);
    }
}
