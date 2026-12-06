using Bsync.Client;
using Microsoft.AspNetCore.Components;
using Microsoft.AspNetCore.Components.Rendering;

namespace Bsync.Blazor.Components;

/// <summary>
/// Cascades the collection's <see cref="SyncStatus"/> to its children and re-renders them when it changes (D6), so any
/// component can take <c>[CascadingParameter] SyncStatus Status</c> to show "offline", "3 changes waiting" or a
/// storage warning without subscribing itself.
/// </summary>
/// <typeparam name="TDocument">The synchronized entity type whose collection's status is shown.</typeparam>
public sealed class SyncStatusProvider<TDocument> : ComponentBase, IDisposable
    where TDocument : class, ISyncEntity
{
    private IDisposable? _subscription;

    [Inject]
    private ISyncCollection<TDocument> Collection { get; set; } = default!;

    /// <summary>The children that receive the status.</summary>
    [Parameter]
    public RenderFragment? ChildContent { get; set; }

    /// <inheritdoc />
    protected override void OnInitialized() =>
        _subscription = Collection.Subscribe(() => _ = InvokeAsync(StateHasChanged));

    /// <inheritdoc />
    protected override void BuildRenderTree(RenderTreeBuilder builder)
    {
        builder.OpenComponent<CascadingValue<SyncStatus>>(0);
        builder.AddComponentParameter(1, nameof(CascadingValue<SyncStatus>.Value), Collection.Status);
        builder.AddComponentParameter(2, nameof(CascadingValue<SyncStatus>.ChildContent), ChildContent);
        builder.CloseComponent();
    }

    /// <inheritdoc />
    public void Dispose() => _subscription?.Dispose();
}
