using System.Collections.Immutable;
using System.Text.Json;
using System.Text.Json.Serialization;
using Bsync.Client;
using Bsync.Conflicts;
using Bsync.Generators;
using Bsync.Protocol;
using Bsync.Server;
using Bsync.Server.AspNetCore;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.TestHost;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Xunit;

namespace Bsync.Tests;

/// <summary>A document whose plumbing the Bsync generator writes (D4).</summary>
[SyncDocument("tickets")]
public partial class Ticket : SyncEntity
{
    [SyncIndexed]
    public string Title { get; set; } = string.Empty;

    [SyncIndexed("by-priority", Version = 2)]
    public int Priority { get; set; }

    [SyncMergeAsSet]
    public List<string> Labels { get; set; } = [];

    [SyncMergeAsCounter]
    [JsonPropertyName("votes")]
    public int Upvotes { get; set; }

    public Dictionary<string, int>? Estimates { get; set; }

    public string[] Watchers { get; set; } = [];

    [JsonExtensionData]
    public Dictionary<string, JsonElement>? Unknown { get; set; }
}

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase)]
[JsonSerializable(typeof(Ticket))]
[JsonSerializable(typeof(PullRequest))]
[JsonSerializable(typeof(PullResult<Ticket>))]
[JsonSerializable(typeof(PushRequest<Ticket>))]
[JsonSerializable(typeof(PushResult<Ticket>))]
public sealed partial class TicketJson : JsonSerializerContext;

/// <summary>D4: the source generator.</summary>
public sealed class GeneratorTests
{
    [Fact(DisplayName = "D4: the generated cloner copies deeply, without reflection or JSON")]
    public void CloneIsDeep()
    {
        var ticket = new Ticket { Id = "t1", Title = "a", Priority = 3, Labels = ["x"], Upvotes = 2, Estimates = new() { ["dev"] = 1 }, Watchers = ["w"], Unknown = new() { ["later"] = JsonDocument.Parse("1").RootElement } };

        var copy = Ticket.SyncClone(ticket);
        copy.Labels.Add("y");
        copy.Estimates!["dev"] = 5;
        copy.Watchers[0] = "z";

        Assert.Equal(("t1", "a", 3, 2), (copy.Id, copy.Title, copy.Priority, copy.Upvotes));
        Assert.Equal(["x"], ticket.Labels);
        Assert.Equal(1, ticket.Estimates!["dev"]);
        Assert.Equal("w", ticket.Watchers[0]);
        Assert.True(copy.Unknown!.ContainsKey("later"));
        Assert.NotSame(ticket.Unknown, copy.Unknown);
    }

    [Fact(DisplayName = "D4: indexes and merge options come from the attributes, with the context's JSON names")]
    public void IndexesAndMergeOptions()
    {
        Assert.Equal(["title", "by-priority"], Ticket.SyncIndexes.All.Select(i => i.Name));
        Assert.Equal(2, Ticket.SyncIndexes.Priority.Version);
        Assert.Equal(["/labels"], Ticket.SyncMergeOptions.Sets);
        Assert.Equal(["/votes"], Ticket.SyncMergeOptions.Counters);
        Assert.Equal("tickets", Ticket.SyncCollection);

        var merged = ThreeWayMerge.Merge(
            new Ticket { Id = "t", Labels = ["a"], Upvotes = 1 },
            new Ticket { Id = "t", Labels = ["a", "b"], Upvotes = 2 },
            new Ticket { Id = "t", Labels = ["a", "c"], Upvotes = 3 },
            TicketJson.Default.Ticket,
            Ticket.SyncMergeOptions);
        Assert.Empty(merged.Conflicts);
        Assert.Equal(["a", "b", "c"], merged.Merged.Labels.Order());
        Assert.Equal(4, merged.Merged.Upvotes);
    }

    [Fact(DisplayName = "D4: the typed registrations wire client and server with the context, indexes and cloner")]
    public async Task TypedRegistrations()
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseTestServer();
        builder.Logging.ClearProviders();
        builder.Services.AddBsyncServer(bsync => bsync.UseInMemory().AddTicket());
        await using var app = builder.Build();
        app.MapBsync(_ => "tenant", allowAnonymous: true);
        await app.StartAsync();
        var services = new ServiceCollection();
        services.AddLogging();
        services.AddBsync(bsync => bsync
            .UseHttp(app.GetTestServer().BaseAddress, _ => app.GetTestServer().CreateClient())
            .UseInMemory()
            .AddTicket(configure: options => options with { Interval = TimeSpan.FromHours(1) }));
        await using var provider = services.BuildServiceProvider();


        await provider.GetRequiredService<ISyncCollection<Ticket>>().SaveAsync(new Ticket { Id = "t1", Title = "hello" });
        var reader = (ISyncDocumentReader<Ticket>)app.Services.GetRequiredService<ISyncAuthority<Ticket>>();
        StoredDocument<Ticket>? stored = null;
        for (var attempt = 0; attempt < 250 && stored is null; attempt++)
        {
            await Task.Delay(20);
            stored = await reader.GetAsync(new SyncCallContext(new(), "tenant"), "t1");
        }

        Assert.Equal("hello", stored!.Document.Title);
    }

    private static (ImmutableArray<Diagnostic> Diagnostics, string[] Sources) Run(string source)
    {
        var references = AppDomain.CurrentDomain.GetAssemblies()
            .Where(a => !a.IsDynamic && a.Location.Length > 0)
            .Select(a => MetadataReference.CreateFromFile(a.Location))
            .Append(MetadataReference.CreateFromFile(typeof(SyncDocumentAttribute).Assembly.Location));
        var compilation = CSharpCompilation.Create("Generated", [CSharpSyntaxTree.ParseText(source)], references, new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary));
        var driver = CSharpGeneratorDriver.Create(new SyncDocumentGenerator()).RunGenerators(compilation);
        var result = driver.GetRunResult();
        return (result.Diagnostics, result.GeneratedTrees.Select(t => t.ToString()).ToArray());
    }

    [Theory(DisplayName = "D4: the generator explains what it cannot do")]
    [InlineData("[Bsync.SyncDocument] public class Plain : Bsync.SyncEntity { }", "BSYNC002")]
    [InlineData("[Bsync.SyncDocument] public partial class Bare { public string Text { get; set; } = \"\"; }", "BSYNC005")]
    [InlineData("[Bsync.SyncDocument] public partial class Lonely : Bsync.SyncEntity { }", "BSYNC001")]
    [InlineData("[Bsync.SyncDocument] public partial class Odd : Bsync.SyncEntity { public System.Collections.Generic.List<Odd> Children { get; set; } = []; }", "BSYNC003")]
    public void Diagnostics(string source, string id)
    {
        var (diagnostics, _) = Run(source);

        Assert.Contains(diagnostics, d => d.Id == id);
    }

    [Fact(DisplayName = "D4: declared ISyncEntity members get the interface, and the generated code compiles")]
    public void DeclaredMembersCompile()
    {
        const string source = """
            using System.Text.Json.Serialization;
            namespace App;
            [Bsync.SyncDocument]
            public partial class Card
            {
                public string Id { get; set; } = "";
                public Bsync.Clocks.HlcTimestamp UpdatedAt { get; set; }
                public bool Deleted { get; set; }
                [Bsync.SyncIndexed] public string? Tag { get; set; }
            }
            [JsonSerializable(typeof(Card))]
            public partial class CardJson : JsonSerializerContext;
            """;
        var (diagnostics, sources) = Run(source);

        Assert.DoesNotContain(diagnostics, d => d.Severity >= DiagnosticSeverity.Warning);
        var generated = Assert.Single(sources);
        Assert.Contains("partial class Card : global::Bsync.ISyncEntity", generated, StringComparison.Ordinal);
        Assert.Contains("const string SyncCollection = \"card\"", generated, StringComparison.Ordinal);
        Assert.Contains("AddCard(this global::Bsync.Client.BsyncClientBuilder", generated, StringComparison.Ordinal);
    }
}
