using System.Diagnostics.CodeAnalysis;
using Bsync.Clocks;
using Bsync.Conflicts;
using Bsync.Diagnostics;
using Bsync.Documents;
using Bsync.Protocol;
using Bsync.Storage;
using Bsync.Transport;

namespace Bsync;

/// <summary>One committed store transaction that changed records.</summary>
/// <param name="Kind">What caused the change.</param>
/// <param name="Ids">
/// The ids of the records that changed, in commit order. Empty in a notification means the changed records are not known
/// (<see cref="Unknown"/>): re-read everything that is shown.
/// </param>
public sealed record SyncChange(SyncChangeKind Kind, IReadOnlyList<string> Ids)
{
    /// <summary>Something may have changed, but not which records (D5): for example another process committed.</summary>
    public static SyncChange Unknown { get; } = new(SyncChangeKind.Remote, []);

    /// <summary>Whether the changed records are not known (<see cref="Ids"/> is empty).</summary>
    public bool IsUnknown => Ids.Count == 0;
}
