using BlazorWorkbench.Testing;
using Microsoft.Playwright;

namespace BlazorWorkbench.E2E.Tests;

/// <summary>The runner's WebView startup, against a stand-in page in Chromium, so it runs on every platform.</summary>
public class HybridWebViewTests(WorkbenchFixture fixture)
{
    private async Task<IPage> AppPageAsync(string origin, string script)
    {
        var page = await (await fixture.Browser.NewContextAsync()).NewPageAsync();
        await page.RouteAsync(origin + "**", route => route.FulfillAsync(new() { ContentType = "text/html", Body = $"<div id=\"app\"></div><script>{script}</script>" }));
        await page.GotoAsync(origin);
        return page;
    }

    [Fact]
    public async Task Opening_the_WebView_waits_until_the_first_document_has_rendered()
    {
        const string origin = "https://first-render.test/";
        var page = await AppPageAsync(origin, "window.render = () => document.getElementById('app').innerHTML = '<main>Scenarios</main>';");

        var open = HybridWebView.OpenAsync(fixture.Browser, new Uri(origin), TestContext.Current.CancellationToken);
        await Task.Delay(1000, TestContext.Current.CancellationToken);
        Assert.False(open.IsCompleted, "The WebView was opened before its first document rendered.");

        await page.EvaluateAsync("() => { window.render(); }");
        Assert.NotNull(await open.WaitAsync(TimeSpan.FromSeconds(15), TestContext.Current.CancellationToken));
        await page.Context.CloseAsync();
    }

    [Fact]
    public async Task A_first_document_that_never_renders_is_an_infrastructure_error()
    {
        var page = await AppPageAsync("https://never-renders.test/", "");
        var error = await Assert.ThrowsAsync<WorkbenchInfrastructureException>(() =>
            HybridWebView.WaitForRenderAsync(page, TimeSpan.FromMilliseconds(500), TestContext.Current.CancellationToken));
        Assert.Contains("https://never-renders.test/", error.Message);
        await page.Context.CloseAsync();
    }
}
