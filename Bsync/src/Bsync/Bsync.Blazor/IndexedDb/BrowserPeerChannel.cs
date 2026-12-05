using Bsync.Client;
using Microsoft.JSInterop;

namespace Bsync.Blazor.IndexedDb;

/// <summary>
/// A <see cref="ISyncPeerChannel"/> over a BroadcastChannel (E1): the tabs of one browser profile that share a replica
/// tell each other about committed changes and ask the lease holder to sync. A message never reaches the tab, or the
/// channel object, that posted it. <c>AddBrowserSyncCollection</c> opens one per account and collection.
/// </summary>
public sealed class BrowserPeerChannel : ISyncPeerChannel
{
    private readonly IJSObjectReference _module;
    private readonly DotNetObjectReference<BrowserPeerChannel> _self;
    private int _id;

    private BrowserPeerChannel(IJSObjectReference module)
    {
        _module = module;
        _self = DotNetObjectReference.Create(this);
    }

    /// <inheritdoc />
    public event Action<SyncPeerMessage>? Received;

    /// <summary>Opens the channel named <paramref name="name"/>; returns <see langword="null"/> where BroadcastChannel is missing.</summary>
    public static async Task<BrowserPeerChannel?> OpenAsync(IJSRuntime js, string name, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(js);
        ArgumentException.ThrowIfNullOrWhiteSpace(name);
        var module = await IndexedDbLocalStore<Placeholder>.ImportAsync(js, cancellationToken).ConfigureAwait(false);
        var channel = new BrowserPeerChannel(module);
        channel._id = await IndexedDbLocalStore<Placeholder>.Call(() => module.InvokeAsync<int>("openPeerChannel", CancellationToken.None, name, channel._self)).ConfigureAwait(false);
        if (channel._id == 0)
        {
            channel._self.Dispose();
            return null;
        }

        if (cancellationToken.IsCancellationRequested)
        {
            await channel.DisposeAsync().ConfigureAwait(false);
            cancellationToken.ThrowIfCancellationRequested();
        }

        return channel;
    }

    /// <inheritdoc />
    public void Post(SyncPeerMessage message)
    {
        ArgumentNullException.ThrowIfNull(message);
        if (Volatile.Read(ref _id) is var id and not 0)
        {
            _ = PostAsync(id, message);
        }
    }

    private async Task PostAsync(int id, SyncPeerMessage message)
    {
        try
        {
            await _module.InvokeVoidAsync("postPeerMessage", id, (int)message.Signal, message.Ids).ConfigureAwait(false);
        }
        catch (Exception error) when (error is JSException or JSDisconnectedException or ObjectDisposedException or TaskCanceledException)
        {
            // A hint: losing it delays a refresh or a push until the next tick or interval.
        }
    }

    /// <summary>Called from JavaScript for a message another tab posted.</summary>
    [JSInvokable]
    public void Receive(int signal, string[] ids)
    {
        if (Enum.IsDefined((SyncPeerSignal)signal))
        {
            Received?.Invoke(new SyncPeerMessage((SyncPeerSignal)signal, ids ?? []));
        }
    }

    /// <inheritdoc />
    public async ValueTask DisposeAsync()
    {
        var id = Interlocked.Exchange(ref _id, 0);
        if (id != 0)
        {
            try
            {
                await _module.InvokeVoidAsync("closePeerChannel", id).ConfigureAwait(false);
            }
            catch (JSDisconnectedException)
            {
            }
        }

        _self.Dispose();
    }

    private sealed class Placeholder : ISyncEntity
    {
        public string Id { get; set; } = string.Empty;

        public Clocks.HlcTimestamp UpdatedAt { get; set; }

        public bool Deleted { get; set; }
    }
}
