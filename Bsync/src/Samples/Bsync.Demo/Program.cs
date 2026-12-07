using Bit.Bsync.Demo;
using Bit.Bsync.Demo.Services;
using Microsoft.AspNetCore.Components.Web;
using Microsoft.AspNetCore.Components.WebAssembly.Hosting;

var builder = WebAssemblyHostBuilder.CreateDefault(args);
builder.RootComponents.Add<App>("#app");
builder.RootComponents.Add<HeadOutlet>("head::after");

builder.Services.AddScoped(sp => new HttpClient { BaseAddress = new Uri(builder.HostEnvironment.BaseAddress) });

// The shared, multi-device playground state. Singleton so it survives page navigation.
builder.Services.AddSingleton<DemoWorkspace>();

await builder.Build().RunAsync();
