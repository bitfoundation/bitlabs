using Bsync.Client;
using Microsoft.AspNetCore.Components;
using Microsoft.AspNetCore.Components.Rendering;

namespace Bsync.Blazor.Components;

/// <summary>One issue shown by <see cref="SyncIssueList{TDocument}"/>, with the actions that settle it.</summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
/// <param name="Issue">The conflict or rejection.</param>
/// <param name="Collection">The collection it belongs to.</param>
public sealed record SyncIssueItem<TDocument>(SyncIssue Issue, ISyncCollection<TDocument> Collection)
    where TDocument : class, ISyncEntity
{
    /// <summary>Sends a rejected change again (after the cause was fixed).</summary>
    public Task<SyncWriteResult> RetryAsync() => Collection.RetryAsync(Issue.Id);

    /// <summary>Gives up a rejected local change and returns to the server's version.</summary>
    public Task<bool> RevertAsync() => Collection.RevertAsync(Issue.Id);

    /// <summary>Keeps the server's version of a conflicted document.</summary>
    public Task<bool> DiscardAsync() => Collection.DiscardConflictAsync(Issue.Id);

    /// <summary>Settles a conflict with <paramref name="resolved"/> (for example a merge of both versions).</summary>
    public Task<SyncWriteResult> ResolveAsync(TDocument resolved) => Collection.ResolveConflictAsync(Issue.Id, resolved);
}

/// <summary>
/// Lists the collection's kept conflicts and rejected changes (D6), conflicts first, and refreshes when they change. The
/// <see cref="ItemTemplate"/> shows each one with its <see cref="SyncIssueItem{TDocument}"/> actions; a collection that
/// cannot list issues renders <see cref="Unsupported"/>.
/// </summary>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
public sealed class SyncIssueList<TDocument> : ComponentBase, IDisposable
    where TDocument : class, ISyncEntity
{
    private IDisposable? _subscription;
    private SyncIssuePage? _page;
    private bool _unsupported;

    [Inject]
    private ISyncCollection<TDocument> Collection { get; set; } = default!;

    /// <summary>Renders one issue.</summary>
    [Parameter]
    [EditorRequired]
    public RenderFragment<SyncIssueItem<TDocument>> ItemTemplate { get; set; } = default!;

    /// <summary>Rendered when there is nothing to settle.</summary>
    [Parameter]
    public RenderFragment? Empty { get; set; }

    /// <summary>Rendered when the collection cannot list issues (a server-connected collection has none).</summary>
    [Parameter]
    public RenderFragment? Unsupported { get; set; }

    /// <summary>The most issues shown. Default 100.</summary>
    [Parameter]
    public int Limit { get; set; } = 100;

    /// <summary>All issues, including those beyond <see cref="Limit"/>.</summary>
    public int Total => _page?.Total ?? 0;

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
            _page = await Collection.GetIssuesAsync(0, Limit).ConfigureAwait(false);
        }
        catch (NotSupportedException)
        {
            _unsupported = true;
        }
    }

    /// <inheritdoc />
    protected override void BuildRenderTree(RenderTreeBuilder builder)
    {
        if (_unsupported)
        {
            builder.AddContent(0, Unsupported);
            return;
        }

        if (_page is not { Items.Count: > 0 } page)
        {
            builder.AddContent(1, Empty);
            return;
        }

        foreach (var issue in page.Items)
        {
            builder.OpenRegion(2);
            builder.AddContent(3, ItemTemplate(new SyncIssueItem<TDocument>(issue, Collection)));
            builder.CloseRegion();
        }
    }

    /// <inheritdoc />
    public void Dispose() => _subscription?.Dispose();
}
