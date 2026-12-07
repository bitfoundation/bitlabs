#if ANDROID
using System.Diagnostics.CodeAnalysis;
using Android.App;
using Android.Content;
using Android.Runtime;
using AndroidX.Work;

namespace Bit.Bsync;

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
        var runtime = BsyncBackgroundSyncRuntime.Current;
        var account = InputData?.GetString("account");
        if (runtime is null || account is null) return Result.InvokeRetry()!;
        var budget = TimeSpan.FromSeconds(25);
        if (InputData!.GetBoolean("foreground", false) && BsyncWorkManagerScheduler.ForegroundNotification is { } notification)
        {
            // Long transfers run in a foreground service so the OS does not stop them after ten minutes of deferrable work.
            var shown = notification(ApplicationContext!);
            var info = OperatingSystem.IsAndroidVersionAtLeast(29)
                ? new ForegroundInfo(NotificationId, shown, (int)Android.Content.PM.ForegroundService.TypeDataSync)
                : new ForegroundInfo(NotificationId, shown);
            SetForegroundAsync(info)!.Get();
            budget = BsyncWorkManagerScheduler.ForegroundBudget;
        }

        var outcome = runtime.RunAsync(account, budget, _stopped.Token).GetAwaiter().GetResult();
        return (outcome == BsyncBackgroundWorkOutcome.Completed ? Result.InvokeSuccess() : Result.InvokeRetry())!;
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
