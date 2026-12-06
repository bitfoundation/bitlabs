#if IOS || MACCATALYST
using BackgroundTasks;
using Bsync.Client;
using Foundation;

namespace Bsync.Maui;

/// <summary>
/// Background sync through <c>BGTaskScheduler</c> processing tasks on iOS and Mac Catalyst (E4). Call
/// <see cref="Register"/> during application launch (not when a page appears) and list <paramref name="identifier"/> in
/// <c>BGTaskSchedulerPermittedIdentifiers</c>. One application-wide task runs <see cref="BackgroundSyncRuntime.ReconcileAsync"/>
/// for every pending account; an expired or unfinished run is submitted again.
/// </summary>
/// <param name="identifier">The permitted task identifier.</param>
public sealed class ProcessingTaskScheduler(string identifier) : IBackgroundWorkScheduler
{
    // This recipe does not promise per-account charging constraints within its application-wide job.
    /// <summary>Network constraints and deferral are honored; per-account charging constraints are not.</summary>
    public BackgroundCapabilities Capabilities { get; } = new(true, true, false);

    /// <summary>Registers the launch handler; returns false when the identifier is not permitted.</summary>
    public bool Register() => BGTaskScheduler.Shared.Register(identifier, null, task => _ = RunAsync(task));

    /// <summary>Submits the application-wide processing task; requests that require charging are unsupported.</summary>
    public Task<BackgroundWorkOutcome> ScheduleAsync(BackgroundWorkRequest request, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (request.Constraints.RequiresCharging) return Task.FromResult(BackgroundWorkOutcome.Unsupported);
        return Task.FromResult(Submit());
    }

    private BackgroundWorkOutcome Submit()
    {
        using var request = new BGProcessingTaskRequest(identifier)
        {
            RequiresNetworkConnectivity = true,
            RequiresExternalPower = false,
            EarliestBeginDate = NSDate.FromTimeIntervalSinceNow(30),
        };
        var accepted = BGTaskScheduler.Shared.Submit(request, out var error);
        error?.Dispose();
        return accepted ? BackgroundWorkOutcome.Scheduled : BackgroundWorkOutcome.DeferredByHost;
    }

    private async Task RunAsync(BGTask task)
    {
        using var expiration = new CancellationTokenSource();
        task.ExpirationHandler = () =>
        {
            try { expiration.Cancel(); } catch (ObjectDisposedException) { }
        };
        var complete = false;
        try
        {
            if (BackgroundSyncRuntime.Current is { } runtime)
                complete = await runtime.ReconcileAsync(TimeSpan.FromSeconds(25), expiration.Token).ConfigureAwait(false);
        }
        catch (Exception) { /* Durable requests stay pending; foreground reconciliation is always available. */ }
        finally
        {
            task.ExpirationHandler = null;
            var succeeded = complete && !expiration.IsCancellationRequested;
            task.SetTaskCompleted(succeeded);
            if (!succeeded)
            {
                try { _ = Submit(); }
                catch (Exception) { /* OS refusal leaves durable work for foreground reconciliation. */ }
            }
        }
    }
}
#endif
