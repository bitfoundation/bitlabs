using System.Text.Json.Serialization;

namespace Bsync.Protocol;

/// <summary>
/// A request carrying a batch of independent operations. The batch is <em>not</em> atomic: each
/// operation has its own outcome and some may be accepted while others conflict.
/// </summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
/// <param name="Operations">The operations, at most one per document.</param>
public sealed record PushRequest<TDocument>(
    [property: JsonPropertyName("operations"), JsonRequired] IReadOnlyList<PushOperation<TDocument>> Operations)
    where TDocument : class, ISyncEntity
{
    /// <summary>
    /// Optional protocol features the replica understands in the response; absent means none. With
    /// <see cref="SyncFeatures.Removals"/>, a write that removes the caller's own read access is answered
    /// <see cref="PushOutcomeKind.Accepted"/> with its version and without a document, and the replica drops its copy (A4);
    /// without it, such a write is answered <c>rejected</c>/<c>forbidden</c> as before. Older servers ignore it.
    /// </summary>
    [JsonPropertyName("features")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public IReadOnlyList<string>? Features { get; init; }

    /// <summary>Whether the replica understands accepted outcomes without a document (A4).</summary>
    internal bool AcceptsHidden => Features?.Contains(SyncFeatures.Removals, StringComparer.Ordinal) == true;
}
