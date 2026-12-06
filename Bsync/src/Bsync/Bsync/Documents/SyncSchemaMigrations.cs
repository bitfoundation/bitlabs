using System.Text.Json.Nodes;

namespace Bsync.Documents;

/// <summary>
/// One step between two schema ids of a collection (C5), as JSON transforms: <see cref="Up"/> turns a document written by
/// an older client into the newer shape, given the stored document in the newer shape (or <see langword="null"/> for a
/// new document) so members the older client does not know are kept, not erased (I17); <see cref="Down"/> turns a newer
/// document into the older shape for older clients' pulls and outcomes.
/// </summary>
/// <param name="From">The older schema id (for example <c>notes-v1</c>).</param>
/// <param name="To">The newer schema id (for example <c>notes-v2</c>).</param>
public sealed record SyncSchemaMigration(string From, string To)
{
    /// <summary>Older shape to newer: (submitted document, stored document in the newer shape or null) → newer document.</summary>
    public required Func<JsonObject, JsonObject?, JsonObject> Up { get; init; }

    /// <summary>Newer shape to older.</summary>
    public required Func<JsonObject, JsonObject> Down { get; init; }

    /// <summary>
    /// A step that copies every member of the stored document the older client does not send, then applies
    /// <paramref name="up"/> (rename or compute members) and <paramref name="down"/>; the usual case when a version only adds
    /// or renames members.
    /// </summary>
    public static SyncSchemaMigration KeepingUnknown(string from, string to, Action<JsonObject>? up = null, Action<JsonObject>? down = null) =>
        new(from, to)
        {
            Up = (submitted, stored) =>
            {
                var result = (JsonObject)submitted.DeepClone();
                up?.Invoke(result);
                if (stored is not null)
                {
                    foreach (var (name, value) in stored)
                    {
                        if (!result.ContainsKey(name))
                        {
                            result[name] = value?.DeepClone();
                        }
                    }
                }

                return result;
            },
            Down = document =>
            {
                var result = (JsonObject)document.DeepClone();
                down?.Invoke(result);
                return result;
            },
        };
}

/// <summary>
/// The schema history of one collection (C5): the current schema id and the steps that lead to it from older ones. A
/// server serves older clients by projecting documents through it (<c>SyncEndpointOptions.Migrations</c>); stored
/// documents are always in the <see cref="Current"/> shape.
/// </summary>
public sealed class SyncSchemaMigrations
{
    private readonly Dictionary<string, SyncSchemaMigration> _byFrom;

    /// <summary>Creates the history. The steps must form one chain ending at <paramref name="current"/>.</summary>
    public SyncSchemaMigrations(string current, IEnumerable<SyncSchemaMigration> steps)
    {
        ArgumentException.ThrowIfNullOrEmpty(current);
        ArgumentNullException.ThrowIfNull(steps);
        Current = current;
        _byFrom = new Dictionary<string, SyncSchemaMigration>(StringComparer.Ordinal);
        foreach (var step in steps)
        {
            if (!_byFrom.TryAdd(step.From, step))
            {
                throw new ArgumentException($"Two steps start at '{step.From}'.", nameof(steps));
            }
        }

        var schemas = new HashSet<string>(StringComparer.Ordinal) { current };
        foreach (var from in _byFrom.Keys)
        {
            var seen = new HashSet<string>(StringComparer.Ordinal);
            var at = from;
            while (at != current)
            {
                if (!seen.Add(at) || !_byFrom.TryGetValue(at, out var step))
                {
                    throw new ArgumentException($"The steps from '{from}' do not lead to '{current}'.", nameof(steps));
                }

                at = step.To;
            }

            schemas.Add(from);
        }

        Schemas = schemas;
    }

    /// <summary>The schema id stored documents have.</summary>
    public string Current { get; }

    /// <summary>Every schema id this history can serve, the current one included.</summary>
    public IReadOnlySet<string> Schemas { get; }

    /// <summary>Whether <paramref name="schema"/> is older and has a path to <see cref="Current"/>.</summary>
    public bool NeedsProjection(string schema) => schema != Current && _byFrom.ContainsKey(schema);

    /// <summary>
    /// Brings a document from <paramref name="schema"/> to <see cref="Current"/>. <paramref name="stored"/> is the stored
    /// document (current shape) or <see langword="null"/>; each step receives it in its own newer shape.
    /// </summary>
    public JsonObject Up(string schema, JsonObject document, JsonObject? stored)
    {
        ArgumentNullException.ThrowIfNull(document);
        var path = Path(schema);
        for (var i = 0; i < path.Count; i++)
        {
            // The stored document in this step's newer shape: down from current through the later steps.
            JsonObject? storedHere = stored;
            for (var j = path.Count - 1; j > i && storedHere is not null; j--)
            {
                storedHere = path[j].Down(storedHere);
            }

            document = path[i].Up(document, storedHere);
        }

        return document;
    }

    /// <summary>Brings a document from <see cref="Current"/> down to <paramref name="schema"/>.</summary>
    public JsonObject Down(string schema, JsonObject document)
    {
        ArgumentNullException.ThrowIfNull(document);
        var path = Path(schema);
        for (var i = path.Count - 1; i >= 0; i--)
        {
            document = path[i].Down(document);
        }

        return document;
    }

    private List<SyncSchemaMigration> Path(string schema)
    {
        var path = new List<SyncSchemaMigration>();
        var at = schema;
        while (at != Current)
        {
            var step = _byFrom.TryGetValue(at, out var found) ? found : throw new ArgumentException($"No path from '{schema}' to '{Current}'.", nameof(schema));
            path.Add(step);
            at = step.To;
        }

        return path;
    }
}
