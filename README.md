# bitlabs

The laboratory to develop and test new ideas.

Each folder in this repository is a self-contained project with its own build, tests, license, and README.
Projects here are experimental: APIs, file formats, and features may change without notice.

## Projects

| Project | Stack | Description |
|---|---|---|
| [BlazorAccessibilityToolkit](BlazorAccessibilityToolkit/README.md) | .NET 10, Blazor, bUnit, Playwright, Roslyn | An accessibility engineering toolkit for Razor components and Blazor apps: audits components and pages (axe-core, optionally IBM Equal Access), drives them with a real keyboard, checks focus, names, roles, states, live regions and WAI-ARIA patterns, checks `.razor` files at compile time with 38 analyzer rules and code fixes, and turns the results into CI-ready reports and gates through the `blazor-a11y` CLI, which also serves the toolkit to coding agents over MCP. |
| [BlazorDesignToolkit](BlazorDesignToolkit/README.md) | .NET 10, Blazor, bUnit, Playwright | An interoperable design-token and theming platform for Blazor apps with accessible, unstyled UI primitives: reads, validates and exports DTCG 2025.10 tokens, checks WCAG 2.2 contrast in every theme combination, switches brand, mode, contrast and density at runtime from one generated stylesheet, exports to Tailwind CSS, Bootstrap and Fluent 2, and gates design systems in CI through the `bdt` CLI. |
| [BlazorNativeSdk](BlazorNativeSdk/README.md) | .NET 10, Blazor, .NET MAUI, WPF, Android, iOS, Windows | One API for device, desktop and lifecycle features in every Blazor host (WebAssembly, Server, MAUI Blazor Hybrid on Android, iOS, Mac Catalyst and Windows, and WPF): camera, barcode, files, secure storage, share, biometrics, clipboard, permissions, notifications, deep links, background work, resumable transfers, windows, tray, hotkeys, menus, IPC and single instance. Each platform is a separate adapter package, and every call returns an honest result that says when a host can't do something. |
| [BlazorProfiler](BlazorProfiler/README.md) | .NET 10, Blazor | A Blazor-specific performance profiler that collects, correlates, and explains performance problems across interactions, component rendering, HTTP, JS interop, runtime/GC, circuits, and browser-perceived latency. Ships a dashboard, 53 diagnostic rules, an MCP endpoint for coding agents, and a CLI for CI gating. |
| [BlazorTestPlatform](BlazorTestPlatform/README.md) | .NET 10/11, Blazor, bUnit, Playwright | A quality platform for Blazor component libraries and apps: write a component story once and run it as a bUnit test, a real-browser interaction test, a visual snapshot, an accessibility audit, a render-performance check and a cross-hosting regression test, then browse it in a component workbench and review the results in a self-hosted test hub or the `btp` CLI. |
| [BlazorWorkbench](BlazorWorkbench/README.md) | .NET 10, Blazor, .NET MAUI, bUnit, Playwright | A component engineering and quality platform for Blazor: preview, configure, document and test Razor components in isolation with strongly typed C# scenarios that simulate services, HTTP, users, culture, time and JavaScript interop. One scenario serves as a live preview, a bUnit render test, a Playwright interaction test, an accessibility scan, a responsive check and a visual regression check, in Interactive Server, WebAssembly and MAUI Blazor Hybrid, through the `workbench` CLI, which also serves the catalog to coding agents over MCP. |
| [Bsync](Bsync/README.md) | .NET 10, Blazor, ASP.NET Core, SQLite, IndexedDB, PostgreSQL, SQL Server, MAUI | Local-first document replication for .NET and Blazor: local writes that never wait for the network, change tracking, retry-safe push, checkpointed pull and pluggable conflict resolution, with durable SQLite and IndexedDB replicas, PostgreSQL, SQL Server and Entity Framework Core authorities, ASP.NET Core endpoints, encrypted attachments and offline orchestration. |
| [DotNetQuery](DotNetQuery/README.md) | .NET 8/10, Blazor, WPF, WinUI, Avalonia, MAUI, Uno | Server-state management for .NET, the idiomatic counterpart to TanStack Query: fetching, caching, deduplication, invalidation, retries, optimistic mutations, pagination, prerender hydration, persistence, offline queues, real-time sync, and DevTools, with first-class Blazor support and XAML adapters. |

DevDeck moved to its own repository: [LBF-Tools/DevDeck](https://github.com/LBF-Tools/DevDeck).

### BlazorAccessibilityToolkit

```
cd BlazorAccessibilityToolkit
dotnet build BlazorAccessibilityToolkit.slnx
dotnet test BlazorAccessibilityToolkit.slnx
dotnet run --project demo/BlazorAccessibilityToolkit.Demo.WebApp
```

Requires the .NET 10 SDK (see [`global.json`](BlazorAccessibilityToolkit/global.json)); the browser suites need Playwright
browsers, and the Blazor Hybrid tests run on Windows only (WebView2). Start with
[getting started](BlazorAccessibilityToolkit/docs/getting-started.md); the guides are in [`BlazorAccessibilityToolkit/docs`](BlazorAccessibilityToolkit/docs).
CI runs on every change under `BlazorAccessibilityToolkit/` through the [BlazorAccessibilityToolkit workflow](.github/workflows/blazoraccessibilitytoolkit.yml).

### BlazorDesignToolkit

```
cd BlazorDesignToolkit
dotnet build BlazorDesignToolkit.slnx
dotnet test tests/BlazorDesignToolkit.Tokens.Tests
dotnet run --project demo/Server
```

Requires the .NET 10 SDK (see [`global.json`](BlazorDesignToolkit/global.json)); the browser suite needs Playwright
browsers, and the integration tests that compile with the real Tailwind CSS and Bootstrap need Node.js
(`npm ci --prefix tests/integration-tools`). Start with
[getting started](BlazorDesignToolkit/docs/getting-started.md); the guides are in [`BlazorDesignToolkit/docs`](BlazorDesignToolkit/docs).
CI runs on every change under `BlazorDesignToolkit/` through the [BlazorDesignToolkit workflow](.github/workflows/blazordesigntoolkit.yml);
packages are released by the [release workflow](.github/workflows/blazordesigntoolkit-release.yml).

### BlazorNativeSdk

```
cd BlazorNativeSdk
dotnet build BlazorNativeSdk.slnx
dotnet test --project tests/BlazorNativeSdk.Core.Tests
dotnet run --project demo/BlazorNativeSdk.Demo.Wasm
```

Requires the .NET 10 SDK (see [`global.json`](BlazorNativeSdk/global.json)); the mobile adapters and the MAUI demo need
the `android`, `ios`, `maccatalyst` and `maui` workloads, and the Windows adapter, the WPF host and their tests build on
Windows only. Start with the [README](BlazorNativeSdk/README.md#getting-started) and the
[architecture](BlazorNativeSdk/docs/architecture.md); the guides are in [`BlazorNativeSdk/docs`](BlazorNativeSdk/docs).
CI runs on every change under `BlazorNativeSdk/` through the [BlazorNativeSdk workflow](.github/workflows/blazornativesdk.yml).

### BlazorProfiler

```
cd BlazorProfiler
dotnet build
dotnet test tests/BlazorProfiler.Core.Tests
dotnet run --project demo/Server
```

Requires the .NET 10 SDK (see [`global.json`](BlazorProfiler/global.json)). Start with
[getting started](BlazorProfiler/docs/getting-started.md); the full documentation is in [`BlazorProfiler/docs`](BlazorProfiler/docs).
CI runs on every change under `BlazorProfiler/` through the [BlazorProfiler workflow](.github/workflows/blazorprofiler.yml).

### BlazorTestPlatform

```
cd BlazorTestPlatform
dotnet build BlazorTestPlatform.slnx
dotnet test --project tests/BlazorTestPlatform.Bunit.Tests
dotnet test --project demo/BlazorTestPlatform.Demo.UI.Tests
dotnet run --project demo/BlazorTestPlatform.Demo.Workbench
```

Requires the .NET 11 SDK (see [`global.json`](BlazorTestPlatform/global.json)) and the .NET 10 runtime; the browser
suites need Playwright browsers. Start with [getting started](BlazorTestPlatform/docs/getting-started.md); the guides
are in [`BlazorTestPlatform/docs`](BlazorTestPlatform/docs).
CI runs on every change under `BlazorTestPlatform/` through the [BlazorTestPlatform workflow](.github/workflows/blazortestplatform.yml).

### BlazorWorkbench

```
cd BlazorWorkbench
dotnet build BlazorWorkbench.slnx
dotnet test BlazorWorkbench.slnx
dotnet run --project demo/BlazorWorkbench.Demo
```

Requires the .NET 10 SDK or later (see [`global.json`](BlazorWorkbench/global.json)); the MAUI projects need Windows and the
`maui-windows` workload (elsewhere use `BlazorWorkbench.Web.slnf`), and the browser suite needs Playwright browsers
(`dotnet run --project src/BlazorWorkbench.Cli -- install-browsers`). Start with
[getting started](BlazorWorkbench/docs/getting-started.md); the guides are in [`BlazorWorkbench/docs`](BlazorWorkbench/docs).
CI runs on every change under `BlazorWorkbench/` through the [BlazorWorkbench workflow](.github/workflows/blazorworkbench.yml);
packages are released by the [release workflow](.github/workflows/blazorworkbench-release.yml).

### Bsync

```
cd Bsync
dotnet build src/Bsync.slnx -c Release
dotnet test src/Tests/Bsync.Tests -c Release
dotnet run --project src/Samples/Bsync.Demo
```

Requires the .NET 10 SDK; the full solution (WPF sample included) builds on Windows, and the test projects build
everywhere. The PostgreSQL and SQL Server suites need a server (`BSYNC_POSTGRES`, `BSYNC_SQLSERVER`), and the browser
suite needs Playwright browsers. Start with [getting started](Bsync/docs/getting-started.md); the guides are in
[`Bsync/docs`](Bsync/docs).
CI runs on every change under `Bsync/` through the [Bsync workflow](.github/workflows/bsync.yml); nightly previews,
release candidates and the optional qualification runs are the other `bsync-*` workflows in
[`.github/workflows`](.github/workflows).

### DotNetQuery

```
cd DotNetQuery
dotnet build DotNetQuery.slnx -c Release
dotnet test DotNetQuery.slnx -c Release
dotnet run --project demo/TodoApp
```

Requires the .NET 8, 9 and 10 SDKs; the full solution (WPF and WinUI adapters included) builds on Windows. Start with
[getting started](DotNetQuery/docs/getting-started.md); the guides are in [`DotNetQuery/docs`](DotNetQuery/docs).
CI runs on every change under `DotNetQuery/` through the [DotNetQuery workflow](.github/workflows/dotnetquery.yml).

## License

Unless a project states otherwise, the code in this repository is licensed under the [MIT License](LICENSE).
Each project folder includes its own `LICENSE` file.
