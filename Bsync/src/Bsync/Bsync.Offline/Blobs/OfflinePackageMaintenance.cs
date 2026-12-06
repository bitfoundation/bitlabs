using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Bsync.Client;
using Bsync.Storage;

namespace Bsync.Blobs;

public sealed partial class OfflinePackageManager
{
    /// <summary>
    /// Restores missing durable package pins after interrupted staging, without network or content verification.
    /// Requires this manager's exact account under exclusive maintenance ownership. Scans at most 16 metadata records;
    /// Bytes charge the sum of manifest item sizes (including repeated hashes), and Items count metadata records.
    /// Unknown manifest schemas fail closed. Dry run reports the same work/continuation without changing pins.
    /// </summary>
    public async Task<MaintenancePageResult> ReconcilePinsAsync(AccountWorkScope scope, MaintenancePageRequest request, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(scope); scope.RequireMaintenance(); MaintenanceOwnerSupport.Validate(request);
        const string prefix = "packages/";
        if (request.Continuation is not null && !request.Continuation.StartsWith(prefix, StringComparison.Ordinal)) throw new ArgumentException("Foreign package cursor.", nameof(request));
        var after = request.Continuation; var examined = 0; long bytes = 0;
        while (examined < Math.Min(request.MaximumItems, 16))
        {
            cancellationToken.ThrowIfCancellationRequested(); scope.RequireMaintenance();
            var page = await _store.ReadPageAsync(prefix, after, 1, cancellationToken).ConfigureAwait(false);
            if (page.Count == 0) return new(examined, bytes, null);
            var record = page[0];
            if (record.Key.Split('/') is ["packages", var package, var revision] && MaintenanceOwnerSupport.Hash(package) && MaintenanceOwnerSupport.Hash(revision))
            {
                var manifest = Decode(record);
                if (record.Key != RevisionKey(manifest.PackageId, manifest.Revision)) throw new InvalidDataException("Package inventory identity mismatch.");
                var size = checked(manifest.Items.Sum(i => i.Size));
                if (size > request.MaximumBytes - bytes) return new(examined, bytes, after, true);
                if (!request.DryRun)
                    foreach (var item in manifest.Items) await _cache.PinAsync(item.Sha256, Owner(manifest), cancellationToken).ConfigureAwait(false);
                bytes += size;
            }
            after = record.Key; examined++;
        }
        return new(examined, bytes, after);
    }
}

/// <summary>Registers how blob maintenance reads package manifests when this assembly loads (D1).</summary>
internal static class PackageOwnerRegistration
{
#pragma warning disable CA2255 // A library registers its own reader for a lower layer's maintenance; nothing else runs.
    [System.Runtime.CompilerServices.ModuleInitializer]
#pragma warning restore CA2255
    internal static void Register() => PackageOwnerManifests.Read = static payload =>
    {
        var manifest = JsonSerializer.Deserialize(payload, PackageJson.Default.OfflinePackageManifest);
        if (manifest is null)
        {
            return null;
        }

        OfflinePackageManager.Validate(manifest);
        return (manifest.PackageId, manifest.Revision, [.. manifest.Items.Select(i => i.Sha256)]);
    };
}
