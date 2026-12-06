using Bsync.Client;
using Bsync.Clocks;
using Bsync.Storage;
using Bsync.Tests.TestSupport;
using Microsoft.Extensions.Time.Testing;
using Xunit;

namespace Bsync.Tests;

/// <summary>
/// E3: a session reports the platform's storage estimate and warns when the origin is nearly full, and asks again for
/// persistent storage on an interval after a refusal, since browsers grant it later.
/// </summary>
public sealed class StoragePressureTests
{
    [Fact(DisplayName = "E3: the status carries the storage estimate, warns near the quota, and persistence is asked for again after its interval")]
    public async Task StoragePressureIsReported()
    {
        var server = InMemorySyncServerRef.Create(SystemPhysicalClock.Instance);
        var time = new FakeTimeProvider(DateTimeOffset.UtcNow);
        var asked = 0;
        await using var session = new SyncSession<Note>(new SyncSessionOptions<Note>
        {
            Cloner = NoteJson.Clone,
            OpenReplica = (account, _) => Task.FromResult(new LocalReplica<Note>(new InMemoryLocalStore<Note>(NoteJson.Clone), account)
            {
                PersistentStorage = false,
                EstimateStorage = _ => Task.FromResult<StorageEstimate?>(new StorageEstimate(90, 100)),
                RequestPersistence = _ => Task.FromResult(Interlocked.Increment(ref asked) >= 1),
            }),
            CreateTransport = _ => new ServerRefTransport(server),
            Interval = TimeSpan.FromMinutes(10),
            PersistenceRetryInterval = TimeSpan.FromHours(1),
            TimeProvider = time,
        });

        await session.GetEngineAsync("alice");
        await WaitAsync(() => session.Status.Storage is not null);
        Assert.Equal(new StorageEstimate(90, 100), session.Status.Storage);
        Assert.True(session.Status.StorageNearlyFull);
        Assert.Equal((false, 0), (session.Status.PersistentStorage, Volatile.Read(ref asked))); // opening already asked

        for (var i = 0; i < 7 && session.Status.PersistentStorage != true; i++)
        {
            time.Advance(TimeSpan.FromMinutes(10)); // idle runs; the seventh is past the retry interval
            await Task.Delay(100);
        }

        await WaitAsync(() => session.Status.PersistentStorage == true);
        Assert.Equal(1, Volatile.Read(ref asked));
    }

    private static async Task WaitAsync(Func<bool> condition)
    {
        var deadline = DateTime.UtcNow.AddSeconds(10);
        while (!condition())
        {
            Assert.True(DateTime.UtcNow < deadline, "Timed out waiting for the session.");
            await Task.Delay(20);
        }
    }
}
