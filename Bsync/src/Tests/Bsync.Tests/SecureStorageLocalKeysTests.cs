using Bsync.Client;
using Bsync.Maui;
using Xunit;

namespace Bsync.Tests;

/// <summary>E4: the secure-storage key provider of Bsync.Maui.</summary>
public sealed class SecureStorageLocalKeysTests
{
    private static readonly LocalKeyReference Reference = new(new AccountScope("app", "test", "alice"), "replica", 1);

    [Fact(DisplayName = "E4: reading never creates a key; provisioning creates one once; a refusing store reads as unavailable")]
    public async Task ProvisionsOnceAndDefersWhenLocked()
    {
        var store = new Dictionary<string, string>(StringComparer.Ordinal);
        var keys = new SecureStorageLocalKeys(name => Task.FromResult(store.GetValueOrDefault(name)), (name, value) => { store[name] = value; return Task.CompletedTask; });
        var locked = new SecureStorageLocalKeys(_ => throw new InvalidOperationException("The keychain is locked."));

        using var before = await keys.AcquireAsync(Reference);
        var created = await keys.ProvisionAsync(Reference);
        var again = await keys.ProvisionAsync(Reference);
        using var after = await keys.AcquireAsync(Reference);
        using var refused = await locked.AcquireAsync(Reference);

        Assert.Equal(LocalKeyState.Unavailable, before.State);
        Assert.Equal((true, false), (created, again));
        Assert.Equal((LocalKeyState.Available, 32), (after.State, after.Key.Length));
        Assert.Equal([SecureStorageLocalKeys.StorageName(Reference)], store.Keys);
        Assert.Equal(LocalKeyState.Unavailable, refused.State);
    }
}
