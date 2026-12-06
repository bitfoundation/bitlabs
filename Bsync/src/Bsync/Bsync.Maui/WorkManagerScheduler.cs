#if ANDROID
using Android.App;
using Android.Content;
using Android.Runtime;
using AndroidX.Work;
using Bsync.Client;
using System.Diagnostics.CodeAnalysis;

namespace Bsync.Maui;

/// <summary>
/// Background sync through Android WorkManager (E4): one unique request per account, with network and charging
/// constraints and exponential backoff. Timing and delivery belong to the OS. Set <see cref="BackgroundSyncRuntime.Current"/>
/// in <c>Application.OnCreate</c> so <see cref="BsyncSyncWorker"/> finds it after a process restart.
/// <para>
/// Long transfers: with <see cref="ForegroundNotification"/> set, requests with a priority of 1 or more run as long-running
/// work in a <c>dataSync</c> foreground service (a notification is shown) with a budget of
/// <see cref="ForegroundBudget"/> instead of 25 seconds. The app's manifest then declares the permissions
/// <c>FOREGROUND_SERVICE</c>, <c>FOREGROUND_SERVICE_DATA_SYNC</c> and <c>POST_NOTIFICATIONS</c>, and the service
/// <c>androidx.work.impl.foreground.SystemForegroundService</c> with <c>android:foregroundServiceType="dataSync"</c>.
/// </para>
/// </summary>
/// <param name="context">An Android context (its application context is used).</param>
public sealed class WorkManagerScheduler(Context context) : IBackgroundWorkScheduler
{
    /// <summary>Network, deferral and charging constraints are honored.</summary>
    public BackgroundCapabilities Capabilities { get; } = new(true, true, true);

    /// <summary>
    /// Builds the notification of foreground (long-running) work; null keeps every request as ordinary deferrable work.
    /// Set it during application bootstrap. The notification needs a channel the app created.
    /// </summary>
    public static Func<Context, Notification>? ForegroundNotification { get; set; }

    /// <summary>The budget of one foreground run. Default 9 minutes (Android stops data-sync services after six hours a day).</summary>
    public static TimeSpan ForegroundBudget { get; set; } = TimeSpan.FromMinutes(9);

    /// <summary>Enqueues the account's unique work (an existing request is kept); acknowledges scheduling, not execution.</summary>

    [DynamicDependency(DynamicallyAccessedMemberTypes.All, typeof(BsyncSyncWorker))]
    public async Task<BackgroundWorkOutcome> ScheduleAsync(BackgroundWorkRequest request, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        var constraints = new Constraints.Builder()
            .SetRequiredNetworkType((request.Constraints.RequiresNetwork ? NetworkType.Connected : NetworkType.NotRequired)!)
            .SetRequiresCharging(request.Constraints.RequiresCharging).Build();
        var data = new Data.Builder()
            .PutString("account", request.Account.StorageKey)
            .PutBoolean("foreground", request.Priority >= 1 && ForegroundNotification is not null)
            .Build();
        var work = new OneTimeWorkRequest.Builder(typeof(BsyncSyncWorker))
            .SetConstraints(constraints).SetInputData(data)
            .SetBackoffCriteria(BackoffPolicy.Exponential!, 30, Java.Util.Concurrent.TimeUnit.Seconds!).Build();
        // Joining the enqueue operation acknowledges scheduling, never execution. KEEP avoids cancellation storms.
        var operation = WorkManager.GetInstance(context.ApplicationContext!).EnqueueUniqueWork(
            "bsync/" + request.Account.StorageKey, ExistingWorkPolicy.Keep!, work);
        await Task.Run(() => operation.Result!.Get(), CancellationToken.None).ConfigureAwait(false);
        return BackgroundWorkOutcome.Scheduled;
    }

    /// <summary>Register in the account deletion callback before deleting its catalog, stores and keys.</summary>
    public async Task CancelAsync(AccountScope account, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        var operation = WorkManager.GetInstance(context.ApplicationContext!).CancelUniqueWork("bsync/" + account.StorageKey);
        await Task.Run(() => operation.Result!.Get(), CancellationToken.None).ConfigureAwait(false);
    }
}

/// <summary>
/// The WorkManager worker that runs one account's work (E4). Its Java name is stable across versions because persisted
/// jobs reference it. Anything but completion (a locked key, a missing runtime, an error) asks WorkManager to retry with
/// backoff: locked-device deferral.
/// </summary>
[Register("dev.bsync.maui.BsyncSyncWorker")]
public sealed class BsyncSyncWorker : Worker
{
    private const int NotificationId = 0x6273; // "bs"
    private readonly CancellationTokenSource _stopped = new();

    /// <summary>Created by WorkManager.</summary>
    public BsyncSyncWorker(Context context, WorkerParameters parameters) : base(context, parameters) { }

    /// <inheritdoc />
    public override Result DoWork()
    {
        var runtime = BackgroundSyncRuntime.Current;
        var account = InputData?.GetString("account");
        if (runtime is null || account is null) return Result.InvokeRetry()!;
        var budget = TimeSpan.FromSeconds(25);
        if (InputData!.GetBoolean("foreground", false) && WorkManagerScheduler.ForegroundNotification is { } notification)
        {
            // Long transfers run in a foreground service so the OS does not stop them after ten minutes of deferrable work.
            var shown = notification(ApplicationContext!);
            var info = OperatingSystem.IsAndroidVersionAtLeast(29)
                ? new ForegroundInfo(NotificationId, shown, (int)Android.Content.PM.ForegroundService.TypeDataSync)
                : new ForegroundInfo(NotificationId, shown);
            SetForegroundAsync(info)!.Get();
            budget = WorkManagerScheduler.ForegroundBudget;
        }

        var outcome = runtime.RunAsync(account, budget, _stopped.Token).GetAwaiter().GetResult();
        return (outcome == BackgroundWorkOutcome.Completed ? Result.InvokeSuccess() : Result.InvokeRetry())!;
    }
    /// <inheritdoc />
    public override void OnStopped()
    {
        try { _stopped.Cancel(); } catch (ObjectDisposedException) { }
        base.OnStopped();
    }
    /// <inheritdoc />
    protected override void Dispose(bool disposing) { if (disposing) _stopped.Dispose(); base.Dispose(disposing); }
}
#endif
