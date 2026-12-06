using Bsync.Protocol;

namespace Bsync.Server;

/// <summary>
/// A pushed write that would change who may read a document (A5), passed to an authority's <c>CanChangeReaders</c> hook
/// when read membership (ADR-015) is configured.
/// </summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
/// <param name="Operation">The operation as submitted.</param>
/// <param name="Current">The stored document, or <see langword="null"/> when the write creates it.</param>
/// <param name="Previous">The principals that may read the document before the write; empty for a new document.</param>
/// <param name="Proposed">The principals the submitted document would grant read access to.</param>
public sealed record SyncReaderChange<TDocument>(
    PushOperation<TDocument> Operation,
    TDocument? Current,
    IReadOnlySet<string> Previous,
    IReadOnlySet<string> Proposed)
    where TDocument : class, ISyncEntity
{
    /// <summary>Principals the write would grant read access to.</summary>
    public IEnumerable<string> Added => Proposed.Where(p => !Previous.Contains(p));

    /// <summary>Principals the write would take read access away from.</summary>
    public IEnumerable<string> Removed => Previous.Where(p => !Proposed.Contains(p));
}

/// <summary>The A5 reader-change check, shared by every authority so they decide the same way.</summary>
internal static class ReaderChanges
{
    /// <summary>
    /// Computes the readers the submitted document would grant and, when they differ from <paramref name="previous"/>,
    /// asks <paramref name="canChange"/>. Returns <see langword="null"/> to continue, or the operation's rejection:
    /// <c>forbidden</c> when the hook refuses, <c>server-error</c> when the <c>Readers</c> callback or the hook throws (A3).
    /// Deletes keep the previous readers, so they are not checked.
    /// </summary>
    public static PushOutcome<TDocument>? Check<TDocument>(
        SyncCallContext context,
        PushOperation<TDocument> operation,
        TDocument? current,
        IEnumerable<string>? previous,
        Func<TDocument, IEnumerable<string>>? readers,
        Func<SyncCallContext, SyncReaderChange<TDocument>, bool>? canChange)
        where TDocument : class, ISyncEntity
    {
        if (readers is null || operation.Document.Deleted)
        {
            return null;
        }

        try
        {
            var proposed = readers(operation.Document).Where(SyncIds.IsValid).ToHashSet(StringComparer.Ordinal);
            if (canChange is null)
            {
                return null;
            }

            var before = (previous ?? []).Where(SyncIds.IsValid).ToHashSet(StringComparer.Ordinal);
            return proposed.SetEquals(before) || canChange(context, new SyncReaderChange<TDocument>(operation, current, before, proposed))
                ? null
                : PushOutcome<TDocument>.Rejected(operation.OperationId, PushErrorCodes.Forbidden);
        }
        catch (Exception failure) when (OperationFailures.IsDeterministic(failure))
        {
            return OperationFailures.Reject<TDocument>(operation.OperationId, PushErrorCodes.ServerError, failure);
        }
    }
}
