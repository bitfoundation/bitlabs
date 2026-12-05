using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;
using System.Text.RegularExpressions;
using Bsync.Clocks;
using Microsoft.JSInterop;

namespace Bsync.Blazor.IndexedDb;

internal sealed record IdbRead(List<IdbRecord?> Records, string? HighWater);

/// <summary>The answer of a commit (P10): new stamps and the dirty count, or the current records after a conflict.</summary>
internal sealed record IdbCommitResult(string Outcome, List<string?>? Stamps, int Dirty, List<IdbRecord?>? Records);
