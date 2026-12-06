using System.Data.Common;
using Bsync.Server;
using Bsync.Tests.TestSupport;
using Microsoft.EntityFrameworkCore;

namespace Bsync.Tests.SqlServer;

/// <summary>D9 on SQL Server: EF Core entity sets as sync collections.</summary>
public sealed class SqlServerEntityFrameworkTests : EntityFrameworkConformance
{
    private SqlServerDatabase _database = null!;

    protected override async Task CreateDatabaseAsync() => _database = await SqlServerDatabase.CreateAsync();

    protected override async Task DropDatabaseAsync() => await _database.DisposeAsync();

    protected override async Task<ISyncAuthority<Note>> AuthorityAsync(ISyncWriteHandler<Note>? handler) =>
        await _database.AuthorityAsync(configure: o => new()
        {
            ConnectionString = o.ConnectionString,
            DocumentType = o.DocumentType,
            Collection = o.Collection,
            PhysicalClock = o.PhysicalClock,
            WriteHandler = handler,
        });

    protected override DbContextOptions<NoteDb> Options(DbConnection? connection = null) =>
        connection is null
            ? new DbContextOptionsBuilder<NoteDb>().UseSqlServer(_database.ConnectionString).Options
            : new DbContextOptionsBuilder<NoteDb>().UseSqlServer(connection).Options;
}
