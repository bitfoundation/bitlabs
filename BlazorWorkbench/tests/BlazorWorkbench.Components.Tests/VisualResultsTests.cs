using BlazorWorkbench.Hosting;

namespace BlazorWorkbench.Components.Tests;

public sealed class VisualResultsTests : IDisposable
{
    private readonly DirectoryInfo _temp = Directory.CreateTempSubdirectory("wb-visual");

    public void Dispose() => _temp.Delete(true);

    private FileVisualResultsProvider Provider()
    {
        Image("baselines", "windows", "inputs-button--primary", "laptop-light.png");
        Image("private", "secret.png");
        return new FileVisualResultsProvider(new WorkbenchHostOptions { BaselineDirectory = Path.Combine(_temp.FullName, "baselines") });
    }

    private void Image(params string[] segments)
    {
        var file = Path.Combine([_temp.FullName, .. segments]);
        Directory.CreateDirectory(Path.GetDirectoryName(file)!);
        File.WriteAllBytes(file, []);
    }

    [Fact]
    public async Task Approved_baselines_are_listed_without_run_results()
    {
        var result = Assert.Single(await Provider().GetAsync("inputs-button--primary", TestContext.Current.CancellationToken));
        Assert.Equal("windows · laptop-light", result.Variant);
        Assert.Equal("Baseline", result.Status);
    }

    [Theory]
    [InlineData("../../private")]
    [InlineData("..\\..\\private")]
    [InlineData("..")]
    [InlineData("")]
    public async Task Scenario_ids_cannot_leave_the_baseline_directory(string scenarioId) =>
        Assert.Empty(await Provider().GetAsync(scenarioId, TestContext.Current.CancellationToken));

    [Fact]
    public async Task An_absolute_path_is_not_a_scenario_id() =>
        Assert.Empty(await Provider().GetAsync(Path.Combine(_temp.FullName, "private"), TestContext.Current.CancellationToken));
}
