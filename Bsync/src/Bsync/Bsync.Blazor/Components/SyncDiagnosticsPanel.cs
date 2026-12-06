using System.Globalization;
using Bsync.Client;
using Bsync.Diagnostics;
using Microsoft.AspNetCore.Components;
using Microsoft.AspNetCore.Components.Rendering;

namespace Bsync.Blazor.Components;

/// <summary>
/// An in-app diagnostics panel (O3): the collection's status (state, detail, pending changes, kept conflicts, rejections,
/// last pull and push, persistent storage and usage) and its issues with their actions (retry, revert, keep the server's
/// version). Plain HTML with <c>bsync-diagnostics</c> class names, for a support page or a developer overlay. Shows no
/// document contents.
/// </summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
public sealed class SyncDiagnosticsPanel<TDocument> : ComponentBase, IDisposable
    where TDocument : class, ISyncEntity
{
    private IDisposable? _subscription;
    private SyncIssuePage? _issues;
    private string? _actionError;

    [Inject]
    private ISyncCollection<TDocument> Collection { get; set; } = default!;

    /// <summary>The most issues listed. Default 20.</summary>
    [Parameter]
    public int IssueLimit { get; set; } = 20;

    /// <inheritdoc />
    protected override async Task OnInitializedAsync()
    {
        _subscription = Collection.Subscribe(() => _ = InvokeAsync(async () =>
        {
            await LoadAsync().ConfigureAwait(false);
            StateHasChanged();
        }));
        await LoadAsync().ConfigureAwait(false);
    }

    private async Task LoadAsync()
    {
        try
        {
            _issues = await Collection.GetIssuesAsync(0, IssueLimit).ConfigureAwait(false);
        }
        catch (NotSupportedException)
        {
            _issues = null;
        }
    }

    /// <inheritdoc />
    protected override void BuildRenderTree(RenderTreeBuilder builder)
    {
        var status = Collection.Status;
        builder.OpenElement(0, "section");
        builder.AddAttribute(1, "class", "bsync-diagnostics");
        builder.OpenElement(2, "dl");
        Row(builder, 3, "State", status.State.ToString());
        Row(builder, 4, "Detail", status.Detail ?? "-");
        Row(builder, 5, "Pending", status.Pending.ToString(CultureInfo.InvariantCulture));
        Row(builder, 6, "Conflicts", status.Conflicts.ToString(CultureInfo.InvariantCulture));
        Row(builder, 7, "Rejected", status.Rejected.ToString(CultureInfo.InvariantCulture));
        Row(builder, 8, "Last pulled", status.LastPulled?.ToString("u", CultureInfo.InvariantCulture) ?? "never");
        Row(builder, 9, "Last pushed", status.LastPushed?.ToString("u", CultureInfo.InvariantCulture) ?? "never");
        Row(builder, 10, "Persistent storage", status.PersistentStorage switch { true => "granted", false => "refused", null => "unknown" });
        Row(builder, 11, "Storage", status.Storage is { } storage
            ? string.Create(CultureInfo.InvariantCulture, $"{storage.Usage / 1048576.0:0.0} of {storage.Quota / 1048576.0:0.0} MiB{(status.StorageNearlyFull ? " (nearly full)" : string.Empty)}")
            : "unknown");
        builder.CloseElement();

        if (_actionError is { } error)
        {
            builder.OpenElement(12, "p");
            builder.AddAttribute(13, "class", "bsync-diagnostics-error");
            builder.AddContent(14, error);
            builder.CloseElement();
        }

        if (_issues is { Items.Count: > 0 } issues)
        {
            builder.OpenElement(15, "ul");
            builder.AddAttribute(16, "class", "bsync-diagnostics-issues");
            foreach (var issue in issues.Items)
            {
                builder.OpenElement(17, "li");
                builder.SetKey(issue.Id);
                builder.AddContent(18, $"{issue.Kind}: {issue.Id}{(issue.ErrorCode is { } code ? $" ({code})" : string.Empty)} ");
                if (issue.Kind == SyncIssueKind.Rejected)
                {
                    Button(builder, 19, "Retry", async () => await Collection.RetryAsync(issue.Id));
                    Button(builder, 20, "Revert", async () => await Collection.RevertAsync(issue.Id));
                }
                else
                {
                    Button(builder, 21, "Keep server version", async () => await Collection.DiscardConflictAsync(issue.Id));
                }

                builder.CloseElement();
            }

            builder.CloseElement();
        }

        builder.CloseElement();
    }

    private static void Row(RenderTreeBuilder builder, int sequence, string name, string value)
    {
        builder.OpenRegion(sequence);
        builder.OpenElement(0, "dt");
        builder.AddContent(1, name);
        builder.CloseElement();
        builder.OpenElement(2, "dd");
        builder.AddContent(3, value);
        builder.CloseElement();
        builder.CloseRegion();
    }

    private void Button(RenderTreeBuilder builder, int sequence, string label, Func<Task> action)
    {
        builder.OpenRegion(sequence);
        builder.OpenElement(0, "button");
        builder.AddAttribute(1, "type", "button");
        builder.AddAttribute(2, "onclick", EventCallback.Factory.Create(this, async () =>
        {
            try
            {
                _actionError = null;
                await action();
            }
            catch (Exception failure) when (failure is not OutOfMemoryException)
            {
                _actionError = failure.Message;
            }

            await LoadAsync();
        }));
        builder.AddContent(3, label);
        builder.CloseElement();
        builder.CloseRegion();
    }

    /// <inheritdoc />
    public void Dispose() => _subscription?.Dispose();
}

/// <summary>
/// Shows an offline diagnostic report (O3), for example one a user exported with
/// <c>OfflineDiagnosticExport.ExportJsonAsync</c> (Bsync.Offline) and sent to support: pass the JSON in <see cref="Json"/> or a
/// report in <see cref="Report"/>. The report holds aggregate counts only.
/// </summary>
public sealed class OfflineDiagnosticReportView : ComponentBase
{
    /// <summary>The exported JSON.</summary>
    [Parameter]
    public string? Json { get; set; }

    /// <summary>A report already read.</summary>
    [Parameter]
    public OfflineDiagnosticReport? Report { get; set; }

    /// <inheritdoc />
    protected override void BuildRenderTree(RenderTreeBuilder builder)
    {
        var report = Report ?? (Json is { } json ? OfflineDiagnosticReport.ReadJson(json) : null);
        builder.OpenElement(0, "section");
        builder.AddAttribute(1, "class", "bsync-diagnostic-report");
        if (report is null)
        {
            builder.AddContent(2, "Not a diagnostic report.");
            builder.CloseElement();
            return;
        }

        builder.OpenElement(3, "p");
        builder.AddContent(4, string.Create(CultureInfo.InvariantCulture, $"Captured {report.CapturedAt:u}; {report.RecordsScanned} records scanned{(report.Truncated ? " (partial)" : string.Empty)}; {report.UnsupportedRecords} unsupported."));
        builder.CloseElement();
        builder.OpenElement(5, "table");
        foreach (var (name, value) in report.Counts.OrderBy(c => c.Key, StringComparer.Ordinal))
        {
            builder.OpenElement(6, "tr");
            builder.SetKey(name);
            builder.OpenElement(7, "th");
            builder.AddContent(8, name);
            builder.CloseElement();
            builder.OpenElement(9, "td");
            builder.AddContent(10, value.ToString(CultureInfo.InvariantCulture));
            builder.CloseElement();
            builder.CloseElement();
        }

        builder.CloseElement();
        builder.CloseElement();
    }
}
