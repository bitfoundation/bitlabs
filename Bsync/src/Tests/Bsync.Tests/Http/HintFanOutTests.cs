using Bsync.Clocks;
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
/// Plan item P3: hint streams subscribe to their authority through one hub keyed by scope, so a commit wakes only its
/// scope's streams and opening a stream does not add a handler to the authority; a stream ends after its lifetime so the
/// client re-authenticates.
/// </summary>
public sealed class HintFanOutTests
{
    /// <summary>An authority whose commits the test raises, counting the handlers attached to it.</summary>
    private sealed class Announcing(ISyncAuthority<Note> inner) : ISyncAuthority<Note>, ISyncCommitNotifier
    {
        private Action<AuthorityCommit>? _committed;
        public int Handlers;

        public event Action<AuthorityCommit>? Committed
        {
            add
            {
                Interlocked.Increment(ref Handlers);
                _committed += value;
            }

            remove
            {
                Interlocked.Decrement(ref Handlers);
                _committed -= value;
            }
        }

        public AuthorityLimits Limits => inner.Limits;

        public void Raise(string scope, IReadOnlyCollection<string>? principals = null) =>
            _committed?.Invoke(new AuthorityCommit(scope, ["n1"]) { Principals = principals });

        public string? HintPrincipal(SyncCallContext caller) => caller.Principal.Identity?.Name;

        public Task<PullResult<Note>> PullAsync(SyncCallContext context, PullRequest request, CancellationToken cancellationToken = default) =>
            inner.PullAsync(context, request, cancellationToken);

        public Task<PushResult<Note>> PushAsync(SyncCallContext context, PushRequest<Note> request, CancellationToken cancellationToken = default) =>
            inner.PushAsync(context, request, cancellationToken);
    }

    private static async Task<(WebApplication App, Announcing Authority)> StartAsync(TimeSpan? lifetime = null)
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.UseTestServer();
        builder.Logging.ClearProviders();
        var app = builder.Build();

        // The test names the caller in a header; membership authorities map the caller to a principal key.
        app.Use((http, next) =>
        {
            if (http.Request.Headers["X-Principal"].ToString() is { Length: > 0 } name)
            {
                http.User = new System.Security.Claims.ClaimsPrincipal(new System.Security.Claims.ClaimsIdentity([new System.Security.Claims.Claim(System.Security.Claims.ClaimTypes.Name, name)], "test"));
            }

            return next(http);
        });
        var authority = new Announcing(InMemorySyncServerRef.Create().Server);
        app.MapSyncCollection("notes", authority, SyncTestHost.Json, new SyncEndpointOptions
        {
            SupportedSchemas = new HashSet<string>([SyncTestHost.SchemaId], StringComparer.Ordinal),
            ResolveScope = http => http.Request.Headers["X-Scope"].ToString(),
            AllowAnonymous = true,
            MaxHintStreamLifetime = lifetime ?? TimeSpan.FromHours(1),
        });
        await app.StartAsync();
        return (app, authority);
    }

    /// <summary>An open hint stream, read in the background into a queue of event names.</summary>
    private sealed class Stream : IDisposable
    {
        private readonly HttpResponseMessage _response;
        private readonly System.Threading.Channels.Channel<string> _events = System.Threading.Channels.Channel.CreateUnbounded<string>();

        public Stream(HttpResponseMessage response, System.IO.Stream body)
        {
            _response = response;
            Ended = Task.Run(async () =>
            {
                using var reader = new StreamReader(body);
                try
                {
                    while (await reader.ReadLineAsync() is { } line)
                    {
                        if (line.StartsWith("event: ", StringComparison.Ordinal))
                        {
                            _events.Writer.TryWrite(line["event: ".Length..]);
                        }
                    }
                }
                catch (Exception error) when (error is IOException or ObjectDisposedException or OperationCanceledException)
                {
                }
                finally
                {
                    _events.Writer.TryComplete();
                }
            });
        }

        /// <summary>Completes when the server ends the stream.</summary>
        public Task Ended { get; }

        /// <summary>The next event name, or null when none arrives in time (or the stream ended).</summary>
        public async Task<string?> NextEventAsync(TimeSpan timeout)
        {
            using var deadline = new CancellationTokenSource(timeout);
            try
            {
                return await _events.Reader.ReadAsync(deadline.Token);
            }
            catch (Exception error) when (error is OperationCanceledException or System.Threading.Channels.ChannelClosedException)
            {
                return null;
            }
        }

        public void Dispose() => _response.Dispose();
    }

    private static async Task<Stream> OpenAsync(WebApplication app, string scope, string? principal = null)
    {
        var client = app.GetTestServer().CreateClient();
        client.DefaultRequestHeaders.Add("Bsync-Protocol", "1");
        client.DefaultRequestHeaders.Add("Bsync-Schema", SyncTestHost.SchemaId);
        client.DefaultRequestHeaders.Add("X-Scope", scope);
        if (principal is not null)
        {
            client.DefaultRequestHeaders.Add("X-Principal", principal);
        }

        var response = await client.GetAsync("sync/collections/notes/hints", HttpCompletionOption.ResponseHeadersRead);
        response.EnsureSuccessStatusCode();
        var stream = new Stream(response, await response.Content.ReadAsStreamAsync());
        Assert.Equal("resync", await stream.NextEventAsync(TimeSpan.FromSeconds(5))); // the initial event: subscribed
        return stream;
    }

    [Fact(DisplayName = "P3: many hint streams attach one handler to the authority, not one each")]
    public async Task StreamsShareOneHandler()
    {
        var (app, authority) = await StartAsync();
        await using var _ = app;

        var streams = new List<Stream>();
        foreach (var scope in new[] { "a", "a", "a", "b", "b" })
        {
            streams.Add(await OpenAsync(app, scope));
        }

        Assert.Equal(1, Volatile.Read(ref authority.Handlers));
        streams.ForEach(s => s.Dispose());
    }

    [Fact(DisplayName = "P3: a commit wakes the streams of its scope only")]
    public async Task CommitsWakeTheirScopeOnly()
    {
        var (app, authority) = await StartAsync();
        await using var _ = app;
        using var a = await OpenAsync(app, "a");
        using var b = await OpenAsync(app, "b");

        authority.Raise("b");
        var heardInA = await a.NextEventAsync(TimeSpan.FromMilliseconds(300));
        var heardInB = await b.NextEventAsync(TimeSpan.FromSeconds(5));
        authority.Raise("a");
        var laterInA = await a.NextEventAsync(TimeSpan.FromSeconds(5));

        Assert.Equal((null, "resync", "resync"), (heardInA, heardInB, laterInA));
    }

    [Fact(DisplayName = "P3: with read membership a commit wakes only the streams of principals that could read a changed document")]
    public async Task CommitsWakeTheirPrincipalsOnly()
    {
        var (app, authority) = await StartAsync();
        await using var _ = app;
        using var alice = await OpenAsync(app, "team", "alice");
        using var bob = await OpenAsync(app, "team", "bob");

        authority.Raise("team", ["bob"]);
        var heardByAlice = await alice.NextEventAsync(TimeSpan.FromMilliseconds(300));
        var heardByBob = await bob.NextEventAsync(TimeSpan.FromSeconds(5));
        authority.Raise("team"); // principals unknown (another instance, a publisher): everyone in the scope wakes
        var unknownAlice = await alice.NextEventAsync(TimeSpan.FromSeconds(5));
        var unknownBob = await bob.NextEventAsync(TimeSpan.FromSeconds(5));

        Assert.Equal((null, "resync", "resync", "resync"), (heardByAlice, heardByBob, unknownAlice, unknownBob));
    }

    [Fact(DisplayName = "P3 I07: a membership authority names the readers before and after a push in its commit")]
    public async Task MembershipCommitsNamePrincipals()
    {
        var server = new InMemorySyncServer<Note>(new InMemorySyncServerOptions<Note>
        {
            Cloner = Bsync.Documents.DocumentCloner.Json(NoteJsonContext.Default.Note),
            Fingerprint = Bsync.Documents.DocumentCloner.JsonFingerprint(NoteJsonContext.Default.Note),
            Readers = note => note.Body.Split(',', StringSplitOptions.RemoveEmptyEntries),
            PrincipalKey = caller => caller.Principal.Identity?.Name,
        });
        var commits = new List<AuthorityCommit>();
        server.Committed += commits.Add;
        var alice = new SyncCallContext(new System.Security.Claims.ClaimsPrincipal(new System.Security.Claims.ClaimsIdentity([new System.Security.Claims.Claim(System.Security.Claims.ClaimTypes.Name, "alice")], "test")), "team");
        var stamp = new HlcTimestamp(SystemPhysicalClock.Instance.NowMilliseconds(), 0, "n");

        await server.PushAsync(alice, new PushRequest<Note>([new PushOperation<Note>("o1", "n1", null, new Note { Id = "n1", Body = "alice,bob", UpdatedAt = stamp })]));
        await server.PushAsync(alice, new PushRequest<Note>([new PushOperation<Note>("o2", "n1", 1, new Note { Id = "n1", Body = "alice", UpdatedAt = stamp })]));

        Assert.Equal(["alice", "bob"], commits[0].Principals!.Order(StringComparer.Ordinal));
        Assert.Equal(["alice", "bob"], commits[1].Principals!.Order(StringComparer.Ordinal)); // bob hears that he lost access
        Assert.Equal("alice", ((ISyncCommitNotifier)server).HintPrincipal(alice));
    }

    [Fact(DisplayName = "P3: 10,000 streams of one scope subscribe, hear only their own principal and unsubscribe in linear time")]
    public void TenThousandStreams()
    {
        var authority = new Announcing(InMemorySyncServerRef.Create().Server);
        var timer = System.Diagnostics.Stopwatch.StartNew();
        var woken = new int[10_000];
        var subscriptions = Enumerable.Range(0, 10_000)
            .Select(i => HintHub.For(authority).Subscribe("tenant", $"user-{i}", () => Interlocked.Increment(ref woken[i])))
            .ToList();
        authority.Raise("tenant", ["user-42"]);
        foreach (var subscription in subscriptions)
        {
            subscription.Dispose();
        }

        timer.Stop();
        Assert.Equal(1, woken.Sum());
        Assert.Equal(1, woken[42]);
        Assert.Equal(0, HintHub.For(authority).ScopeCount);
        Assert.Equal(1, authority.Handlers); // one handler on the authority for all of them
        Assert.True(timer.Elapsed < TimeSpan.FromSeconds(2), $"10,000 streams took {timer.Elapsed}.");
    }

    [Fact(DisplayName = "P3: a hint stream ends after its lifetime, so the client reconnects and is authorized again")]
    public async Task StreamEndsAfterItsLifetime()
    {
        var (app, _) = await StartAsync(TimeSpan.FromMilliseconds(300));
        await using var __ = app;
        using var stream = await OpenAsync(app, "a");

        await stream.Ended.WaitAsync(TimeSpan.FromSeconds(10));
    }
}
