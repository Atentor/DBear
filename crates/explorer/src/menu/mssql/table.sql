WITH src AS (
    SELECT o.object_id,QUOTENAME(SCHEMA_NAME(o.schema_id))+N'.'+QUOTENAME(o.name) AS q
    FROM sys.tables o WHERE o.object_id=@id
), fields AS (
@fields
), scripts AS (
    SELECT 1 AS step, N'-- Estrutura lógica. Confira opções de armazenamento, segurança e recursos especiais antes de recriar.'
        +NCHAR(10)+N'CREATE TABLE '+q+N' ('+NCHAR(10)
        +(SELECT CASE WHEN COUNT(line)=COUNT(*) THEN STRING_AGG(line,N','+NCHAR(10)) WITHIN GROUP (ORDER BY column_id) END FROM fields)
        +NCHAR(10)+N');' AS DDL
    FROM src
    UNION ALL
    SELECT 2,DDL FROM (@indexes) idx
    UNION ALL
    SELECT step,DDL FROM (@constraints) c WHERE step>0
    UNION ALL
    SELECT 5,N'EXEC sys.sp_addextendedproperty @name=N''MS_Description'', @value=N'''
        +REPLACE(CONVERT(nvarchar(max),ep.value),N'''',N'''''')+N''', @level0type=N''SCHEMA'', @level0name=N'''
        +REPLACE(OBJECT_SCHEMA_NAME(ep.major_id),N'''',N'''''')+N''', @level1type=N''TABLE'', @level1name=N'''
        +REPLACE(OBJECT_NAME(ep.major_id),N'''',N'''''')+N''''
        +CASE WHEN ep.minor_id=0 THEN N'' ELSE N', @level2type=N''COLUMN'', @level2name=N'''
            +REPLACE(COL_NAME(ep.major_id,ep.minor_id),N'''',N'''''')+N'''' END+N';'
    FROM sys.extended_properties ep
    WHERE ep.class=1 AND ep.major_id=@id AND ep.name=N'MS_Description' AND ep.value IS NOT NULL
)
SELECT CASE WHEN COUNT(DDL)=COUNT(*) THEN
    STRING_AGG(DDL COLLATE DATABASE_DEFAULT,NCHAR(10)) WITHIN GROUP (ORDER BY step,DDL COLLATE DATABASE_DEFAULT)
    END AS DDL FROM scripts
