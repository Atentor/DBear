//! Reviewable, server-side SQL Server backups. No shell, client path or credentials.
use database::mssql_sql::{literal, quote_ident};

fn media(file: &str) -> Result<String, String> {
    let path = file.trim();
    if path.is_empty()
        || path.contains(['\r', '\n', '\0'])
        || path.encode_utf16().count() > 260
        || !path.to_ascii_lowercase().ends_with(".bak")
    {
        return Err(
            "Informe o caminho de um arquivo .bak no servidor com até 260 caracteres.".into(),
        );
    }
    Ok(literal(path))
}

pub fn backup(database: &str, file: &str, compress: bool) -> Result<String, String> {
    let path = media(file)?;
    if database.eq_ignore_ascii_case("tempdb") {
        return Err("O SQL Server não permite backup do tempdb.".into());
    }
    let compression = if compress { "COMPRESSION, " } else { "" };
    Ok(format!(
        "-- O arquivo fica no servidor. NOINIT preserva backups anteriores no arquivo.\nBACKUP DATABASE {} TO DISK = {path}\nWITH COPY_ONLY, NOINIT, {compression}CHECKSUM, STATS = 10;\nRESTORE HEADERONLY FROM DISK = {path};",
        quote_ident(database)
    ))
}

pub fn verify(file: &str, position: u32) -> Result<String, String> {
    let path = media(file)?;
    if !(1..=65535).contains(&position) {
        return Err("Informe uma posição válida do backup.".into());
    }
    Ok(format!(
        "-- Confere a mídia e mostra os arquivos sem restaurar o banco.\nRESTORE HEADERONLY FROM DISK = {path};\nRESTORE FILELISTONLY FROM DISK = {path} WITH FILE = {position};\nRESTORE VERIFYONLY FROM DISK = {path} WITH FILE = {position};"
    ))
}
pub fn restore(database: &str, file: &str, target: &str, position: u32) -> Result<String, String> {
    let path = media(file)?;
    let target = target.trim();
    if target.is_empty()
        || target.encode_utf16().count() > 128
        || target.contains(['\r', '\n', '\0'])
        || target.eq_ignore_ascii_case(database)
        || !(1..=65535).contains(&position)
    {
        return Err("Informe um novo nome de banco e uma posição válida do backup.".into());
    }
    let name = literal(target);
    Ok(format!(
        r#"-- Verifica a mídia antes de restaurar em um banco novo. Use somente uma origem confiável.
DECLARE @dest sysname = {name}, @backup nvarchar(4000) = {path};
IF DB_ID(@dest) IS NOT NULL THROW 50001, N'O banco de destino já existe.', 1;
BEGIN TRY
RESTORE VERIFYONLY FROM DISK = {path} WITH FILE = {position};
DECLARE @files TABLE (
    LogicalName nvarchar(128), PhysicalName nvarchar(260), [Type] char(1), FileGroupName nvarchar(128),
    Size numeric(20,0), MaxSize numeric(20,0), FileId bigint, CreateLSN numeric(25,0),
    DropLSN numeric(25,0), UniqueId uniqueidentifier, ReadOnlyLSN numeric(25,0), ReadWriteLSN numeric(25,0),
    BackupSizeInBytes bigint, SourceBlockSize int, FileGroupId int, LogGroupGUID uniqueidentifier,
    DifferentialBaseLSN numeric(25,0), DifferentialBaseGUID uniqueidentifier, IsReadOnly bit,
    IsPresent bit, TDEThumbprint varbinary(32), SnapshotUrl nvarchar(360)
);
INSERT INTO @files EXEC(N'RESTORE FILELISTONLY FROM DISK = ' + {escaped_path} + N' WITH FILE = {position}');
IF NOT EXISTS (SELECT 1 FROM @files WHERE [Type]='D')
    OR EXISTS (SELECT 1 FROM @files WHERE [Type] NOT IN ('D','L') OR IsPresent=0)
    THROW 50002, N'Use o editor para mapear os arquivos especiais desse backup.', 1;
DECLARE @data nvarchar(4000) = CONVERT(nvarchar(4000),SERVERPROPERTY('InstanceDefaultDataPath')),
        @log nvarchar(4000) = CONVERT(nvarchar(4000),SERVERPROPERTY('InstanceDefaultLogPath')),
        @prefix nvarchar(40) = CONVERT(nvarchar(36),NEWID()), @moves nvarchar(max);
IF @data IS NULL OR @log IS NULL THROW 50003, N'Confira as pastas padrão da instância.', 1;
SELECT @moves = STRING_AGG(CONVERT(nvarchar(max), N'MOVE N' + QUOTENAME(LogicalName,'''') +
    N' TO N''' + REPLACE(CASE WHEN [Type]='L' THEN @log ELSE @data END,'''','''''') +
    @prefix + N'_' + CONVERT(nvarchar(20),FileId) +
    CASE WHEN [Type]='L' THEN N'.ldf''' WHEN FileId=1 THEN N'.mdf''' ELSE N'.ndf''' END),N', ')
FROM @files;
DECLARE @cmd nvarchar(max) = N'RESTORE DATABASE ' + QUOTENAME(@dest) +
    N' FROM DISK = @p WITH FILE = {position}, RECOVERY, STATS = 10, ' + @moves;
EXEC sys.sp_executesql @cmd, N'@p nvarchar(4000)', @p = @backup;
END TRY
BEGIN CATCH
    THROW;
END CATCH;"#,
        escaped_path = literal(&path)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_new_targets_and_quoted_names() {
        assert!(backup("tempdb", "a.bak", false).is_err());
        let backup = backup("a]b", "/temp/d'on.bak", false).unwrap();
        assert!(
            backup.contains("[a]]b]")
                && backup.contains("N'/temp/d''on.bak'")
                && backup.contains("COPY_ONLY, NOINIT")
        );
        assert!(restore("existing", "file.bak", "existing", 1).is_err());
        assert!(verify("file.bak", 0).is_err());
        let sql = restore("dbear", "/tmp/o'ne.bak", "d'emo", 2).unwrap();
        assert!(
            sql.contains("N'd''emo'") && sql.contains("FILE = 2") && !sql.contains("WITH REPLACE")
        );
    }
}
