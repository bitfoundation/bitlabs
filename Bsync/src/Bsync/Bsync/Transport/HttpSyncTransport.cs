using System.Net;
using System.Net.Http.Json;
using System.Runtime.CompilerServices;
using System.Text.Json;
using System.Text.Json.Serialization.Metadata;
using Bsync.Protocol;

namespace Bsync.Transport;

/// <summary>
/// An <see cref="ISyncTransport{TDocument}"/> for the HTTP binding (docs/protocol.md §8). Failures are
/// classified: <see cref="SyncResetRequiredException"/> for <c>reset-required</c>,
/// <see cref="SyncProtocolException"/> for malformed responses, and <see cref="SyncTransportException"/> with
/// <see cref="SyncTransportException.IsTransient"/> and <see cref="SyncTransportException.RetryAfter"/> for
/// everything else, including network errors and timeouts. Caller cancellation surfaces as
/// <see cref="OperationCanceledException"/>.
/// </summary>
/// <remarks>
/// Credentials are the <see cref="HttpClient"/>'s concern (a <see cref="DelegatingHandler"/> adding a bearer
/// token, or browser cookies). This type never logs request or response bodies.
/// </remarks>
/// <typeparam name="TDocument">The synchronized entity type.</typeparam>
public sealed class HttpSyncTransport<TDocument> : ISyncTransport<TDocument>
    where TDocument : class, ISyncEntity
{
    /// <summary>The protocol version this client speaks.</summary>
    public const string ProtocolVersion = "1";

    private readonly HttpClient _http;
    private readonly HttpSyncTransportOptions _options;
    private readonly SyncJsonTypes<TDocument> _json;
    private readonly string _pullPath;
    private readonly string _pushPath;
    private readonly string _hintsPath;
    private volatile bool _batchOffered;
    private volatile bool _pushBatchOffered;
    private volatile bool _streamOffered;

    /// <summary>Creates the transport.</summary>
    public HttpSyncTransport(HttpClient http, HttpSyncTransportOptions options, SyncJsonTypes<TDocument> json)
    {
        ArgumentNullException.ThrowIfNull(http);
        ArgumentNullException.ThrowIfNull(options);
        ArgumentNullException.ThrowIfNull(json);
        if (!SyncIds.IsValid(options.Collection) || string.IsNullOrWhiteSpace(options.SchemaId))
        {
            throw new ArgumentException("A valid collection and schema id are required.", nameof(options));
        }

        ArgumentOutOfRangeException.ThrowIfLessThanOrEqual(options.RequestTimeout, TimeSpan.Zero, nameof(options.RequestTimeout));
        _http = http;
        _options = options;
        _json = json;
        var basePath = $"{options.BasePath.Trim('/')}/collections/{Uri.EscapeDataString(options.Collection)}";
        _pullPath = $"{basePath}/pull";
        _pushPath = $"{basePath}/push";
        _hintsPath = $"{basePath}/hints";
    }

    /// <inheritdoc />
    public async Task<PullResult<TDocument>> PullAsync(PullRequest request, CancellationToken cancellationToken = default)
    {
        var result = await PullCoreAsync(request, cancellationToken).ConfigureAwait(false);
        if (_options.PullBatch is { } shared)
        {
            _streamOffered = result.Features?.Contains(SyncFeatures.PullStream, StringComparer.Ordinal) == true;
            shared.Remember(_options.Collection, request with { Since = result.Checkpoint }, _json.PullRequest);
        }

        return result;
    }

    private async Task<PullResult<TDocument>> PullCoreAsync(PullRequest request, CancellationToken cancellationToken)
    {
        // C2: the account's live stream may already have delivered the answer to exactly this request.
        if (_options.PullBatch?.TakePage(_options.Collection, request, _json.PullRequest) is { } page)
        {
            try
            {
                return page.Deserialize(_json.PullResult) ?? throw new SyncProtocolException("The server streamed an empty pull result.");
            }
            catch (JsonException error)
            {
                throw new SyncProtocolException("The server streamed a malformed pull result.", error);
            }
        }

        if (_options.PullBatch is { } batch && _batchOffered)
        {
            try
            {
                var (status, body) = await batch.PullAsync(_options.Collection, request, _json.PullRequest, cancellationToken).ConfigureAwait(false);
                if (status != 200)
                {
                    var (code, detail, reason) = HttpProblems.ReadProblem(body);
                    throw HttpProblems.ToException(status, code, detail, reason, retryAfter: null);
                }

                var batched = body.Deserialize(_json.PullResult) ?? throw new SyncProtocolException("The server returned an empty pull result.");
                _pushBatchOffered = batched.Features?.Contains(SyncFeatures.PushBatch, StringComparer.Ordinal) == true;
                return batched;
            }
            catch (NotSupportedException)
            {
                _batchOffered = false; // the server stopped offering batches (for example after a downgrade)
            }
            catch (JsonException error)
            {
                throw new SyncProtocolException("The server returned a malformed pull result.", error);
            }
        }

        var result = await SendAsync(_pullPath, request, _json.PullRequest, _json.PullResult, cancellationToken).ConfigureAwait(false);
        _batchOffered = result.Features?.Contains(SyncFeatures.PullBatch, StringComparer.Ordinal) == true;
        _pushBatchOffered = result.Features?.Contains(SyncFeatures.PushBatch, StringComparer.Ordinal) == true;
        return result;
    }

    /// <inheritdoc />
    /// <remarks>With <see cref="HttpSyncTransportOptions.PullBatch"/> and a server offering <c>push-batch</c>, pushes of the
    /// account's collections that start together go in one request (C3).</remarks>
    public async Task<PushResult<TDocument>> PushAsync(PushRequest<TDocument> request, CancellationToken cancellationToken = default)
    {
        if (_options.PullBatch is { } batch && _pushBatchOffered)
        {
            try
            {
                var (status, body) = await batch.PushAsync(_options.Collection, request, _json.PushRequest, cancellationToken).ConfigureAwait(false);
                if (status != 200)
                {
                    var (code, detail, reason) = HttpProblems.ReadProblem(body);
                    throw HttpProblems.ToException(status, code, detail, reason, retryAfter: null);
                }

                return body.Deserialize(_json.PushResult) ?? throw new SyncProtocolException("The server returned an empty push result.");
            }
            catch (NotSupportedException)
            {
                _pushBatchOffered = false; // the server stopped offering batches
            }
            catch (JsonException error)
            {
                throw new SyncProtocolException("The server returned a malformed push result.", error);
            }
        }

        return await SendAsync(_pushPath, request, _json.PushRequest, _json.PushResult, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// Opens the server's hint stream (Server-Sent Events) and yields a <see cref="StreamEventKind.Resync"/> event
    /// when the server announces changes (once on connect, then after each commit in the caller's scope). Hints
    /// carry no data: the caller pulls. The sequence ends when the server closes the stream; network failures
    /// surface as <see cref="SyncTransportException"/>. Throws <see cref="NotSupportedException"/> if the server
    /// has no hint endpoint. With <see cref="HttpSyncTransportOptions.PullBatch"/> and a server offering <c>pull-stream</c>,
    /// it listens on the account's one live stream instead, which carries the pages the next pulls are answered from (C2).
    /// </summary>
    public async IAsyncEnumerable<StreamEvent<TDocument>> StreamAsync(
        Checkpoint since,
        [EnumeratorCancellation] CancellationToken cancellationToken = default)
    {
        if (_options.PullBatch is { } shared && _streamOffered && shared.StreamOffered)
        {
            var (changes, subscription) = shared.Listen(_options.Collection);
            using (subscription)
            {
                var refused = false;
                while (true)
                {
                    bool more;
                    try
                    {
                        more = await changes.WaitToReadAsync(cancellationToken).ConfigureAwait(false);
                    }
                    catch (NotSupportedException)
                    {
                        refused = true;
                        break;
                    }

                    if (!more)
                    {
                        yield break;
                    }

                    while (changes.TryRead(out _))
                    {
                    }

                    yield return StreamEvent<TDocument>.Resync();
                }

                if (!refused)
                {
                    yield break;
                }
            }
        }

        using var message = new HttpRequestMessage(HttpMethod.Get, _hintsPath);
        message.Headers.Add("Bsync-Protocol", ProtocolVersion);
        message.Headers.Add("Bsync-Schema", _options.SchemaId);
        message.Headers.Accept.ParseAdd("text/event-stream");
        message.Options.Set(new HttpRequestOptionsKey<bool>("WebAssemblyEnableStreamingResponse"), true);

        HttpResponseMessage response;
        try
        {
            response = await _http.SendAsync(message, HttpCompletionOption.ResponseHeadersRead, cancellationToken).ConfigureAwait(false);
        }
        catch (HttpRequestException error)
        {
            throw new SyncTransportException(SyncErrorCodes.Unavailable, "The server could not be reached.", isTransient: true, innerException: error);
        }

        using (response)
        {
            if (response.StatusCode is HttpStatusCode.NotFound or HttpStatusCode.MethodNotAllowed)
            {
                throw new NotSupportedException("The server does not offer change hints.");
            }

            if (!response.IsSuccessStatusCode)
            {
                throw await HttpProblems.ToExceptionAsync(response, cancellationToken).ConfigureAwait(false);
            }

            using var reader = new StreamReader(await response.Content.ReadAsStreamAsync(cancellationToken).ConfigureAwait(false));
            var sawEvent = false;
            while (true)
            {
                string? line;
                try
                {
                    line = await reader.ReadLineAsync(cancellationToken).ConfigureAwait(false);
                }
                catch (IOException error)
                {
                    throw new SyncTransportException(SyncErrorCodes.Unavailable, "The hint stream was interrupted.", isTransient: true, innerException: error);
                }

                if (line is null)
                {
                    yield break;
                }

                if (line.Length == 0)
                {
                    // A blank line ends an event; comments (": keep-alive") never set sawEvent.
                    if (sawEvent)
                    {
                        sawEvent = false;
                        yield return StreamEvent<TDocument>.Resync();
                    }
                }
                else if (!line.StartsWith(':'))
                {
                    sawEvent = true;
                }
            }
        }
    }

    private async Task<TResponse> SendAsync<TRequest, TResponse>(
        string path,
        TRequest body,
        JsonTypeInfo<TRequest> requestType,
        JsonTypeInfo<TResponse> responseType,
        CancellationToken cancellationToken)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        timeout.CancelAfter(_options.RequestTimeout);

        using var message = new HttpRequestMessage(HttpMethod.Post, path)
        {
            Content = JsonContent.Create(body, requestType),
        };
        message.Headers.Add("Bsync-Protocol", ProtocolVersion);
        message.Headers.Add("Bsync-Schema", _options.SchemaId);

        HttpResponseMessage response;
        try
        {
            response = await _http.SendAsync(message, HttpCompletionOption.ResponseHeadersRead, timeout.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            throw new SyncTransportException(SyncErrorCodes.Unavailable, "The request timed out.", isTransient: true);
        }
        catch (HttpRequestException error)
        {
            throw new SyncTransportException(SyncErrorCodes.Unavailable, "The server could not be reached.", isTransient: true, innerException: error);
        }

        using (response)
        {
            if (!response.IsSuccessStatusCode)
            {
                throw await HttpProblems.ToExceptionAsync(response, timeout.Token).ConfigureAwait(false);
            }

            try
            {
                return await response.Content.ReadFromJsonAsync(responseType, timeout.Token).ConfigureAwait(false)
                    ?? throw new SyncProtocolException("The server returned an empty body.");
            }
            catch (JsonException error)
            {
                throw new SyncProtocolException("The server returned a malformed response.", error);
            }
            catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
            {
                throw new SyncTransportException(SyncErrorCodes.Unavailable, "The response timed out.", isTransient: true);
            }
        }
    }
}
