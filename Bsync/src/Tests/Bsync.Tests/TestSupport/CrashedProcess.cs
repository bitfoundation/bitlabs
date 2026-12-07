using System.Diagnostics;
using Microsoft.Data.Sqlite;

namespace Bit.Bsync.Tests.TestSupport;

/// <summary>
/// Kills a helper process mid-write and waits until its SQLite databases can be opened again, as a restarted app would
/// find them. Windows signals a killed process's exit before it has released the process's file locks and unmapped its
/// <c>-shm</c> views ("the time it takes for the operating system to unlock these locks depends upon available system
/// resources", <c>LockFileEx</c>); until then the first opener's WAL recovery fails with <c>SQLITE_IOERR</c> or
/// <c>SQLITE_BUSY</c>. On a slow CI runner that window is long enough to fail a test that reopens at once.
/// </summary>
internal static class CrashedProcess
{
    /// <summary>Kills the process tree, waits for its exit, then for each database to open (WAL recovery included).</summary>
    public static async Task KillAsync(Process process, CancellationToken cancellationToken, params string[] databases)
    {
        process.Kill(entireProcessTree: true);
        await process.WaitForExitAsync(cancellationToken);
        foreach (var database in databases)
        {
            await DatabaseReleasedAsync(database, cancellationToken);
        }
    }

    /// <summary>
    /// Opens <paramref name="path"/> once the dead process no longer holds it. Only the transient errors of a release in
    /// progress are retried, for at most 15 seconds; corruption or any other error fails the test as before.
    /// </summary>
    public static async Task DatabaseReleasedAsync(string path, CancellationToken cancellationToken)
    {
        if (!File.Exists(path))
        {
            return;
        }

        var connectionString = new SqliteConnectionStringBuilder { DataSource = path, Mode = SqliteOpenMode.ReadWrite, Pooling = false }.ToString();
        var deadline = DateTime.UtcNow.AddSeconds(15);
        while (true)
        {
            try
            {
                await using var connection = new SqliteConnection(connectionString);
                await connection.OpenAsync(cancellationToken);
                await using var command = connection.CreateCommand();
                command.CommandText = "PRAGMA schema_version";
                await command.ExecuteScalarAsync(cancellationToken);
                return;
            }
            catch (SqliteException error) when (error.SqliteErrorCode is 5 or 10 && DateTime.UtcNow < deadline)
            {
                // SQLITE_BUSY or SQLITE_IOERR while the operating system finishes releasing the dead process's handles.
                await Task.Delay(50, cancellationToken);
            }
        }
    }
}
