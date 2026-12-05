using System.Diagnostics;
using System.Diagnostics.Metrics;
using Bsync.Diagnostics;
using Bsync.Protocol;

namespace Bsync.Server;

/// <summary>
/// A3: an operation that fails deterministically (application code throws, or the stored document cannot be read) is
/// rejected on its own with a stable code, instead of failing the whole push with a retryable 503 that the replica would
/// resend forever. Infrastructure faults (database, I/O, timeouts, cancellation) still propagate and stay retryable.
/// </summary>
internal static class OperationFailures
{
    private static readonly Counter<long> Failures = SyncDiagnostics.Meter.CreateCounter<long>(
        "bsync.authority.operation_failures", "{operation}",
        "Operations rejected because application code or a stored document failed deterministically (A3), by error code.");

    /// <summary>Whether <paramref name="error"/> would fail again on every retry (so it rejects the operation).</summary>
    public static bool IsDeterministic(Exception error) => error is not (OperationCanceledException or System.Data.Common.DbException
        or TimeoutException or IOException or OutOfMemoryException or SyncTransportException);

    /// <summary>
    /// Rejects one operation with <paramref name="code"/> (<see cref="PushErrorCodes.ServerError"/> or
    /// <see cref="PushErrorCodes.InvalidDocument"/>), counting it and recording the exception on the current activity. The
    /// message never carries the exception's text, which may describe server internals.
    /// </summary>
    public static PushOutcome<TDocument> Reject<TDocument>(string operationId, string code, Exception error)
        where TDocument : class, ISyncEntity
    {
        Failures.Add(1, new KeyValuePair<string, object?>("error.type", code));
        Activity.Current?.AddException(error);
        return PushOutcome<TDocument>.Rejected(
            operationId,
            code,
            code == PushErrorCodes.InvalidDocument ? "The server cannot read the stored document." : "The server could not apply this change.");
    }
}
