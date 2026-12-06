using System.Runtime.Versioning;
using System.Security.Cryptography;

namespace Bsync.Blobs;

/// <summary>
/// Platform AES-256-GCM boundary. Format is a fresh 12-byte random nonce, ciphertext, then a 16-byte tag.
/// Implementations authenticate all associated data and return no plaintext on failure. Keys are exactly 32 bytes.
/// </summary>
/// <remarks>
/// B12: the built-in implementations never encrypt with the given key directly. Each seal uses a subkey derived with
/// HKDF-SHA256 from the key and a digest of the associated data (<see cref="DeriveEnvelopeKey"/>), so every envelope
/// context (an object generation, a chunk, a part, a metadata record) has its own AES key and the random-nonce limit
/// applies per context instead of per key. The envelope format is unchanged. Opening tries the derived key and then the
/// key itself, so envelopes written before 0.6.0 stay readable; envelopes written since are not readable by 0.5.0.
/// </remarks>
public abstract class BlobEncryption
{
    /// <summary>Encrypts with a new cryptographically random nonce on every invocation, including retries.</summary>
    public abstract ValueTask<byte[]> SealAsync(ReadOnlyMemory<byte> key, ReadOnlyMemory<byte> plaintext, ReadOnlyMemory<byte> associatedData, CancellationToken cancellationToken = default);
    /// <summary>Authenticates the complete envelope before returning plaintext. Authentication failure throws CryptographicException.</summary>
    public abstract ValueTask<byte[]> OpenAsync(ReadOnlyMemory<byte> key, ReadOnlyMemory<byte> envelope, ReadOnlyMemory<byte> associatedData, CancellationToken cancellationToken = default);

    /// <summary>
    /// The per-context subkey (B12): HKDF-SHA256 with input key <paramref name="key"/>, no salt, and info
    /// <c>"Bsync.blob-envelope/2\0"</c> followed by SHA-256 of <paramref name="associatedData"/>; 32 bytes. Exposed so
    /// independent implementations (for example the format vectors) can reproduce it.
    /// </summary>
    public static byte[] DeriveEnvelopeKey(ReadOnlySpan<byte> key, ReadOnlySpan<byte> associatedData)
    {
        if (key.Length != 32) throw new ArgumentException("Expected a 256-bit key.", nameof(key));
        var info = new byte[EnvelopeInfo.Length + 32];
        EnvelopeInfo.CopyTo(info);
        SHA256.HashData(associatedData, info.AsSpan(EnvelopeInfo.Length));
        var derived = new byte[32];
        HKDF.DeriveKey(HashAlgorithmName.SHA256, key, derived, [], info);
        return derived;
    }

    private static ReadOnlySpan<byte> EnvelopeInfo => "Bsync.blob-envelope/2\0"u8;
}

/// <summary>Native platform AES-GCM. Browser hosts use BrowserBlobEncryption from Bsync.Blazor.</summary>
[UnsupportedOSPlatform("browser")]
public sealed class PlatformBlobEncryption : BlobEncryption
{
    /// <inheritdoc />
    public override ValueTask<byte[]> SealAsync(ReadOnlyMemory<byte> key, ReadOnlyMemory<byte> plaintext, ReadOnlyMemory<byte> associatedData, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (key.Length != 32) throw new ArgumentException("Expected a 256-bit key.", nameof(key));
        var result = new byte[checked(plaintext.Length + 28)];
        RandomNumberGenerator.Fill(result.AsSpan(0, 12));
        var subkey = DeriveEnvelopeKey(key.Span, associatedData.Span);
        try
        {
            using var aes = new AesGcm(subkey, 16);
            aes.Encrypt(result.AsSpan(0, 12), plaintext.Span, result.AsSpan(12, plaintext.Length), result.AsSpan(result.Length - 16), associatedData.Span);
            return ValueTask.FromResult(result);
        }
        finally { CryptographicOperations.ZeroMemory(subkey); }
    }

    /// <inheritdoc />
    public override ValueTask<byte[]> OpenAsync(ReadOnlyMemory<byte> key, ReadOnlyMemory<byte> envelope, ReadOnlyMemory<byte> associatedData, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (key.Length != 32) throw new ArgumentException("Expected a 256-bit key.", nameof(key));
        if (envelope.Length < 28) throw new CryptographicException("Truncated blob envelope.");
        var result = new byte[envelope.Length - 28];
        var subkey = DeriveEnvelopeKey(key.Span, associatedData.Span);
        try
        {
            if (TryOpen(subkey, envelope.Span, associatedData.Span, result) || TryOpen(key.Span, envelope.Span, associatedData.Span, result))
            {
                return ValueTask.FromResult(result);
            }

            throw new AuthenticationTagMismatchException("The blob envelope failed authentication.");
        }
        catch { CryptographicOperations.ZeroMemory(result); throw; }
        finally { CryptographicOperations.ZeroMemory(subkey); }
    }

    // The derived key first (0.6.0 and later), then the key itself (envelopes written before B12).
    private static bool TryOpen(ReadOnlySpan<byte> key, ReadOnlySpan<byte> envelope, ReadOnlySpan<byte> associatedData, Span<byte> result)
    {
        try
        {
            using var aes = new AesGcm(key, 16);
            aes.Decrypt(envelope[..12], envelope.Slice(12, result.Length), envelope[^16..], result, associatedData);
            return true;
        }
        catch (AuthenticationTagMismatchException)
        {
            return false;
        }
    }
}
