using Bsync.Client;

namespace Bsync.Maui;

/// <summary>A fresh account lifetime. The host validates account availability, protected keys and credentials here.</summary>
public interface IBackgroundAccountScope : IAsyncDisposable
{
    /// <summary>The account.</summary>
    AccountScope Account { get; }

    /// <summary>The account's background work dispatcher.</summary>
    BackgroundWorkDispatcher Dispatcher { get; }

    /// <summary>Runs the account's work (sync, transfers) within the dispatcher's budget.</summary>
    Task<BackgroundWorkOutcome> ExecuteAsync(CancellationToken cancellationToken);
}

/// <summary>
/// Initialized from Application.OnCreate/AppDelegate launch on every process start, before scheduler callbacks.
/// Factories must not capture a page, WebView, UI session or access token. Only opaque account storage keys enter OS job data.
/// A locked device surfaces as <see cref="BackgroundWorkOutcome.KeyUnavailable"/>: the schedulers retry later instead of
/// failing the work (locked-device deferral).
/// </summary>
/// <param name="openAccount">Opens a fresh account lifetime by storage key, or returns null when it is unavailable.</param>
/// <param name="pendingAccounts">The storage keys of accounts with pending work (at most 100).</param>
/// <param name="timeProvider">The time source.</param>
public sealed class BackgroundSyncRuntime(
    Func<string, CancellationToken, Task<IBackgroundAccountScope?>> openAccount,
    Func<CancellationToken, Task<IReadOnlyList<string>>> pendingAccounts,
    TimeProvider? timeProvider = null)
{
    private readonly TimeProvider _time = timeProvider ?? TimeProvider.System;
    /// <summary>The runtime the OS callbacks use. Set it during application bootstrap only, never while jobs run.</summary>
    public static BackgroundSyncRuntime? Current { get; set; }

    /// <summary>Runs one account's work within <paramref name="budget"/>; never throws for host or work failures.</summary>
    public async Task<BackgroundWorkOutcome> RunAsync(string storageKey, TimeSpan budget, CancellationToken cancellationToken)
    {
        ArgumentNullException.ThrowIfNull(storageKey);
        ArgumentOutOfRangeException.ThrowIfLessThanOrEqual(budget, TimeSpan.Zero);
        if (storageKey.Length != 64 || storageKey.Any(c => !(c is >= '0' and <= '9' or >= 'a' and <= 'f')))
            return BackgroundWorkOutcome.Failed;
        using var deadline = new CancellationTokenSource(budget, _time);
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, deadline.Token);
        var started = _time.GetTimestamp();
        try
        {
            BackgroundWorkOutcome outcome;
            await using (var scope = await openAccount(storageKey, stop.Token).ConfigureAwait(false))
            {
            if (scope is null) return BackgroundWorkOutcome.DeferredByHost;
            if (scope.Account.StorageKey != storageKey) return BackgroundWorkOutcome.Failed;
            var remaining = budget - _time.GetElapsedTime(started);
            if (remaining <= TimeSpan.Zero || stop.IsCancellationRequested) return BackgroundWorkOutcome.Canceled;
            outcome = await scope.Dispatcher.RunAsync(scope.Account, remaining, (_, ct) => scope.ExecuteAsync(ct), stop.Token).ConfigureAwait(false);
            }
            // Disposal is joined even when the host ignores cancellation; report overruns after ownership is released.
            return stop.IsCancellationRequested || _time.GetElapsedTime(started) >= budget ? BackgroundWorkOutcome.Canceled : outcome;
        }
        catch (ReplicaKeyUnavailableException) { return BackgroundWorkOutcome.KeyUnavailable; }
        catch (OperationCanceledException) { return BackgroundWorkOutcome.Canceled; }
        catch (Exception) { return BackgroundWorkOutcome.Failed; }
    }

    /// <summary>Bounded sequential processing for platforms with an application-wide job identifier and for foreground fallback.</summary>
    public async Task<bool> ReconcileAsync(TimeSpan budget, CancellationToken cancellationToken)
    {
        ArgumentOutOfRangeException.ThrowIfLessThanOrEqual(budget, TimeSpan.Zero);
        using var deadline = new CancellationTokenSource(budget, _time);
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, deadline.Token);
        var started = _time.GetTimestamp();
        var accounts = await pendingAccounts(stop.Token).ConfigureAwait(false);
        if (accounts.Count > 100) throw new InvalidOperationException("Background account enumeration exceeds its declared bound.");
        var complete = true;
        foreach (var storageKey in accounts.Distinct(StringComparer.Ordinal))
        {
            var remaining = budget - _time.GetElapsedTime(started);
            if (remaining <= TimeSpan.Zero || stop.IsCancellationRequested) return false;
            var outcome = await RunAsync(storageKey, remaining, stop.Token).ConfigureAwait(false);
            complete &= outcome == BackgroundWorkOutcome.Completed;
        }
        return complete && !stop.IsCancellationRequested;
    }
}
