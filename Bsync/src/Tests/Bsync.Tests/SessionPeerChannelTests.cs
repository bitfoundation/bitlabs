using Bsync.Client;
using Bsync.Server;
using Bsync.Storage;
using Bsync.Tests.TestSupport;
using Xunit;

namespace Bsync.Tests;

/// <summary>
/// Plan item E1: sessions sharing a replica (browser tabs) announce committed changes to each other, a follower refreshes
/// only for real changes, and a follower's write makes the lease holder sync at once.
/// </summary>
public sealed class SessionPeerChannelTests : IAsyncLifetime
{
    private readonly InMemorySyncServerRef _server = InMemorySyncServerRef.Create();
    private readonly InMemoryLocalStore<Note> _store = new(NoteJson.Clone);
    private readonly Hub _hub = new();
    private readonly List<SyncSession<Note>> _sessions = [];
    private int _leased;

    public Task InitializeAsync() => Task.CompletedTask;

    public async Task DisposeAsync()
    {
        foreach (var session in _sessions)
        {
            await session.DisposeAsync();
        }
    }

    /// <summary>An in-process stand-in for a BroadcastChannel: delivers to every member except the sender.</summary>
    private sealed class Hub
    {
        private readonly List<Member> _members = [];

        public Member Join()
        {
            var member = new Member(this);
            lock (_members)
            {
                _members.Add(member);
            }

            return member;
        }

        public void Send(Member sender, SyncPeerMessage message)
        {
            Member[] others;
            lock (_members)
            {
                others = [.. _members.Where(m => m != sender)];
            }

            foreach (var other in others)
            {
                ThreadPool.QueueUserWorkItem(_ => other.Deliver(message));
            }
        }

        public void Leave(Member member)
        {
            lock (_members)
            {
                _members.Remove(member);
            }
        }
    }

    private sealed class Member(Hub hub) : ISyncPeerChannel
    {
        public event Action<SyncPeerMessage>? Received;

        public void Post(SyncPeerMessage message) => hub.Send(this, message);

        public void Deliver(SyncPeerMessage message) => Received?.Invoke(message);

        public ValueTask DisposeAsync()
        {
            hub.Leave(this);
            return ValueTask.CompletedTask;
        }
    }

    private sealed class Lease(Action release) : IAsyncDisposable
    {
        public ValueTask DisposeAsync()
        {
            release();
            return ValueTask.CompletedTask;
        }
    }

    private SyncSession<Note> Session(TimeSpan followerRefresh, bool peers = true)
    {
        var session = new SyncSession<Note>(new()
        {
            OpenReplica = (_, _) => Task.FromResult(new LocalReplica<Note>(_store, "node")),
            CreateTransport = _ => new InProcessTransport<Note>(_server.Server),
            Cloner = NoteJson.Clone,
            AcquireLease = (_, _) => Task.FromResult<IAsyncDisposable?>(
                Interlocked.CompareExchange(ref _leased, 1, 0) == 0 ? new Lease(() => Volatile.Write(ref _leased, 0)) : null),
            Interval = TimeSpan.FromHours(1),
            FollowerRefresh = followerRefresh,
            OpenPeerChannel = peers ? (_, _) => Task.FromResult<ISyncPeerChannel?>(_hub.Join()) : null,
        });
        _sessions.Add(session);
        return session;
    }

    private static async Task<SyncEngine<Note>> StartAsync(SyncSession<Note> session, SyncState state)
    {
        var reached = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        session.Changed += () =>
        {
            if (session.Status.State == state)
            {
                reached.TrySetResult();
            }
        };
        var engine = await session.GetEngineAsync("account");
        await reached.Task.WaitAsync(TimeSpan.FromSeconds(10));
        return engine;
    }

    [Fact(DisplayName = "E1: a change committed by the lease holder reaches a follower at once, without its refresh tick")]
    public async Task FollowerHearsChanges()
    {
        var leader = await StartAsync(Session(TimeSpan.FromHours(1)), SyncState.Synced);
        var follower = Session(TimeSpan.FromHours(1));
        await StartAsync(follower, SyncState.Follower);
        var heard = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        follower.Changed += () => heard.TrySetResult();

        await leader.WriteAsync(new Note { Id = "n1", Title = "from the leader" });

        await heard.Task.WaitAsync(TimeSpan.FromSeconds(5));
    }

    [Fact(DisplayName = "E1: with a peer channel, an idle follower's refresh ticks raise no Changed events")]
    public async Task IdleFollowerIsQuiet()
    {
        await StartAsync(Session(TimeSpan.FromHours(1)), SyncState.Synced);
        var follower = Session(TimeSpan.FromMilliseconds(20));
        await StartAsync(follower, SyncState.Follower);
        await Task.Delay(100);
        var events = 0;
        follower.Changed += () => Interlocked.Increment(ref events);

        await Task.Delay(400);

        Assert.Equal(0, Volatile.Read(ref events));
    }

    [Fact(DisplayName = "E1: when a follower is shown while the lease holder is hidden, the lease moves to the shown session")]
    public async Task LeaseMovesToTheVisibleSession()
    {
        var hidden = Session(TimeSpan.FromSeconds(5));
        await StartAsync(hidden, SyncState.Synced);
        var shown = Session(TimeSpan.FromSeconds(5));
        await StartAsync(shown, SyncState.Follower);

        hidden.ReportVisibility(false);
        shown.ReportVisibility(true);

        for (var attempt = 0; attempt < 250 && !(shown.Status.State != SyncState.Follower && hidden.Status.State == SyncState.Follower); attempt++)
        {
            await Task.Delay(20);
        }

        Assert.NotEqual(SyncState.Follower, shown.Status.State);
        Assert.Equal(SyncState.Follower, hidden.Status.State); // and it does not take the lease back while hidden
        await Task.Delay(300);
        Assert.Equal(SyncState.Follower, hidden.Status.State);
    }

    [Fact(DisplayName = "E1: a shown lease holder keeps the lease when another session is shown")]
    public async Task ShownLeaseHolderKeepsTheLease()
    {
        var first = Session(TimeSpan.FromSeconds(5));
        await StartAsync(first, SyncState.Synced);
        var second = Session(TimeSpan.FromSeconds(5));
        await StartAsync(second, SyncState.Follower);

        second.ReportVisibility(true);
        await Task.Delay(300);

        Assert.Equal(SyncState.Follower, second.Status.State);
        Assert.NotEqual(SyncState.Follower, first.Status.State);
    }

    [Fact(DisplayName = "E1: a follower's local write makes the lease holder push at once, not at its next interval")]
    public async Task FollowerWriteIsPushedPromptly()
    {
        await StartAsync(Session(TimeSpan.FromHours(1)), SyncState.Synced);
        var follower = Session(TimeSpan.FromHours(1));
        var engine = await StartAsync(follower, SyncState.Follower);

        await engine.WriteAsync(new Note { Id = "f1", Title = "from a follower" });
        await follower.NotifyLocalWriteAsync();

        for (var attempt = 0; attempt < 250 && _server.Server.GetVersion("f1") is null; attempt++)
        {
            await Task.Delay(20);
        }

        Assert.NotNull(_server.Server.GetVersion("f1"));
    }
}
