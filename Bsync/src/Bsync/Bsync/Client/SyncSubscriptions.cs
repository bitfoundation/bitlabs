using System.Text.Json;
using System.Text.Json.Serialization;
using Bsync.Protocol;
using Bsync.Transport;

namespace Bsync.Client;

/// <summary>
/// The sync-rule subscriptions of a collection's replicas (C1): which server-defined rules, with which parameters, the
/// replica holds. Changes take effect at the next sync (requested at once): a new subscription downloads its documents, and
/// a dropped one evicts the documents no other subscription holds. Progress is kept per subscription in the replica's
/// checkpoint, so subscriptions survive restarts until changed.
/// </summary>
/// <remarks>
/// <see cref="Subscribe"/> and <see cref="Unsubscribe"/> change the subscriptions the replica already holds;
/// <see cref="Set"/> replaces them. Upload local changes before unsubscribing: an evicted document with changes not yet
/// uploaded is hidden and parked as <c>forbidden</c>, like any document that leaves the caller's view.
/// </remarks>
public class SyncSubscriptions
{
    private readonly Lock _gate = new();
    private readonly List<SyncSubscription> _adds = [];
    private readonly List<SyncSubscription> _removes = [];
    private readonly HashSet<SyncSubscription> _refused = [];
    private List<SyncSubscription>? _replace;
    private IReadOnlyList<SyncSubscription> _held = [];

    /// <summary>Raised after every change, so the session can sync.</summary>
    public event Action? Changed;

    /// <summary>The subscriptions the replica holds or will hold at the next sync.</summary>
    public IReadOnlyList<SyncSubscription> Current
    {
        get
        {
            lock (_gate)
            {
                return Desired(_held);
            }
        }
    }

    /// <summary>
    /// Subscriptions the server refused (the caller may not hold them, or no longer may). They are not pulled again until
    /// subscribed again; a refused subscription the replica held is evicted through a reset of the replica.
    /// </summary>
    public IReadOnlyList<SyncSubscription> Refused
    {
        get
        {
            lock (_gate)
            {
                return [.. _refused];
            }
        }
    }

    /// <summary>Holds <paramref name="rule"/> with <paramref name="parameter"/> (none for a rule bound to the caller).</summary>
    public void Subscribe(string rule, string? parameter = null) => Change(new SyncSubscription(rule, parameter), add: true);

    /// <summary>Stops holding <paramref name="rule"/> with <paramref name="parameter"/>.</summary>
    public void Unsubscribe(string rule, string? parameter = null) => Change(new SyncSubscription(rule, parameter), add: false);

    /// <summary>Holds exactly <paramref name="subscriptions"/>.</summary>
    public void Set(IEnumerable<SyncSubscription> subscriptions)
    {
        ArgumentNullException.ThrowIfNull(subscriptions);
        lock (_gate)
        {
            _replace = [.. subscriptions.Distinct()];
            _adds.Clear();
            _removes.Clear();
            _refused.Clear();
        }

        Changed?.Invoke();
    }

    private void Change(SyncSubscription subscription, bool add)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(subscription.Rule);
        lock (_gate)
        {
            (add ? _removes : _adds).Remove(subscription);
            if (add)
            {
                _refused.Remove(subscription);
            }

            var list = add ? _adds : _removes;
            if (!list.Contains(subscription))
            {
                list.Add(subscription);
            }
        }

        Changed?.Invoke();
    }

    /// <summary>The desired set given what the replica holds; called by the transport before each pull.</summary>
    internal IReadOnlyList<SyncSubscription> Desired(IReadOnlyList<SyncSubscription> held)
    {
        lock (_gate)
        {
            IEnumerable<SyncSubscription> desired = _replace ?? held;
            return [.. desired.Concat(_adds).Except(_removes).Except(_refused).Distinct()];
        }
    }

    /// <summary>Records a refusal by the server.</summary>
    internal void Refuse(SyncSubscription subscription)
    {
        lock (_gate)
        {
            _refused.Add(subscription);
        }
    }

    /// <summary>Records what the replica now holds; pending changes stay until the state that includes them is stored.</summary>
    internal void Held(IReadOnlyList<SyncSubscription> held)
    {
        lock (_gate)
        {
            _held = held;
        }
    }
}

/// <summary>The subscriptions of the <typeparamref name="TDocument"/> collection (C1), as <c>AddBsync</c> registers them.</summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
public sealed class SyncSubscriptions<TDocument> : SyncSubscriptions
    where TDocument : class, ISyncEntity;

/// <summary>
/// The transport of a collection that replicates by sync rules (C1): it pulls each subscription in turn, keeping each one's
/// checkpoint inside the replica's single checkpoint, and evicts a dropped subscription by pulling it as leaving. Against a
/// collection without rules, with no subscriptions, it passes requests through unchanged.
/// </summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
/// <param name="inner">The server transport.</param>
/// <param name="subscriptions">The subscriptions.</param>
public sealed class SubscriptionTransport<TDocument>(ISyncTransport<TDocument> inner, SyncSubscriptions subscriptions) : ISyncTransport<TDocument>
    where TDocument : class, ISyncEntity
{
    private const string Prefix = "bsync-rules:";

    /// <inheritdoc />
    public async Task<PullResult<TDocument>> PullAsync(PullRequest request, CancellationToken cancellationToken = default)
    {
        var state = Decode(request.Since);
        var desired = subscriptions.Desired([.. state.Buckets.Where(b => !b.Leaving).Select(b => b.Subscription)]);
        if (desired.Count == 0 && state.Buckets.Count == 0)
        {
            return await inner.PullAsync(request, cancellationToken).ConfigureAwait(false);
        }

        // Reconcile: new subscriptions start from the beginning; dropped ones are pulled as leaving, from the beginning.
        foreach (var subscription in desired)
        {
            if (state.Buckets.Find(b => b.Subscription == subscription) is { } bucket)
            {
                if (bucket.Leaving)
                {
                    bucket.Leaving = false;
                    bucket.Checkpoint = null;
                    bucket.Done = false;
                }
            }
            else
            {
                state.Buckets.Add(new SubscriptionBucket { Subscription = subscription });
            }
        }

        foreach (var bucket in state.Buckets.Where(b => !b.Leaving && !desired.Contains(b.Subscription)))
        {
            bucket.Leaving = true;
            bucket.Checkpoint = null;
            bucket.Done = false;
        }

        if (state.Buckets.Count == 0)
        {
            subscriptions.Held([]);
            return new PullResult<TDocument>([], Encode(state), HasMore: false);
        }

        if (state.Buckets.All(b => b.Done))
        {
            // A new round: every subscription is pulled until it has nothing more.
            state.Buckets.ForEach(b => b.Done = false);
        }

        // Leaving subscriptions first, so evictions are not delayed behind downloads.
        var next = state.Buckets.Where(b => !b.Done).OrderByDescending(b => b.Leaving).First();
        var others = state.Buckets.Where(b => b != next && !b.Leaving).Select(b => b.Subscription).ToList();
        PullResult<TDocument> result;
        try
        {
            result = await inner.PullAsync(
                request with { Since = new Checkpoint(next.Checkpoint), Subscription = next.Subscription, Also = others, Leaving = next.Leaving },
                cancellationToken).ConfigureAwait(false);
        }
        catch (SyncTransportException error) when (error.ErrorCode == SyncErrorCodes.Forbidden)
        {
            // The caller may not hold this subscription (any more): stop asking for it. Documents it brought must go,
            // and only a resnapshot knows which, so a subscription that was held resets the replica.
            subscriptions.Refuse(next.Subscription);
            state.Buckets.Remove(next);
            if (next.Checkpoint is not null && !next.Leaving)
            {
                throw new SyncResetRequiredException("A subscription is no longer allowed.", ResetReasons.ScopeChanged);
            }

            subscriptions.Held([.. state.Buckets.Where(b => !b.Leaving).Select(b => b.Subscription)]);
            return new PullResult<TDocument>([], Encode(state), HasMore: state.Buckets.Any(b => !b.Done));
        }

        next.Checkpoint = result.Checkpoint.Value;
        if (!result.HasMore)
        {
            next.Done = true;
            if (next.Leaving)
            {
                state.Buckets.Remove(next);
            }
        }

        subscriptions.Held([.. state.Buckets.Where(b => !b.Leaving).Select(b => b.Subscription)]);
        return result with { Checkpoint = Encode(state), HasMore = state.Buckets.Any(b => !b.Done) };
    }

    /// <inheritdoc />
    public Task<PushResult<TDocument>> PushAsync(PushRequest<TDocument> request, CancellationToken cancellationToken = default) =>
        inner.PushAsync(request, cancellationToken);

    /// <inheritdoc />
    public IAsyncEnumerable<StreamEvent<TDocument>> StreamAsync(Checkpoint since, CancellationToken cancellationToken = default) =>
        inner.StreamAsync(since, cancellationToken);

    private static SubscriptionState Decode(Checkpoint checkpoint) =>
        checkpoint.Value is { } value && value.StartsWith(Prefix, StringComparison.Ordinal)
            ? JsonSerializer.Deserialize(value[Prefix.Length..], SubscriptionJson.Default.SubscriptionState) ?? new SubscriptionState()
            : new SubscriptionState();

    private static Checkpoint Encode(SubscriptionState state) => new(Prefix + JsonSerializer.Serialize(state, SubscriptionJson.Default.SubscriptionState));
}

/// <summary>Per-subscription progress, inside the replica's checkpoint (C1).</summary>
internal sealed class SubscriptionState
{
    [JsonPropertyName("b")]
    public List<SubscriptionBucket> Buckets { get; set; } = [];
}

/// <summary>One subscription's position (C1).</summary>
internal sealed class SubscriptionBucket
{
    [JsonPropertyName("s")]
    public SyncSubscription Subscription { get; set; } = new(string.Empty);

    [JsonPropertyName("c")]
    public string? Checkpoint { get; set; }

    [JsonPropertyName("l")]
    public bool Leaving { get; set; }

    [JsonPropertyName("d")]
    public bool Done { get; set; }
}

[JsonSerializable(typeof(SubscriptionState))]
internal sealed partial class SubscriptionJson : JsonSerializerContext;
