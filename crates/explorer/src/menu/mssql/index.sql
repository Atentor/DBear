SELECT CASE
    WHEN i.has_filter=1 AND i.filter_definition IS NULL THEN NULL
    WHEN i.type=5 THEN CONVERT(nvarchar(max),N'CREATE CLUSTERED COLUMNSTORE INDEX ')+QUOTENAME(i.name)+N' ON '+t.q
    WHEN i.type=6 THEN N'CREATE NONCLUSTERED COLUMNSTORE INDEX '+QUOTENAME(i.name)+N' ON '+t.q
         +N' ('+inc.columns_sql+N')'+ISNULL(N' WHERE '+i.filter_definition,N'')
    WHEN i.is_primary_key=1 OR i.is_unique_constraint=1
    THEN N'ALTER TABLE '+t.q+N' ADD CONSTRAINT '+QUOTENAME(i.name)
         +CASE WHEN i.is_primary_key=1 THEN N' PRIMARY KEY ' ELSE N' UNIQUE ' END
         +i.type_desc COLLATE DATABASE_DEFAULT+N' ('+k.keys_sql+N')'
    ELSE N'CREATE '+CASE WHEN i.is_unique=1 THEN N'UNIQUE ' ELSE N'' END
         +i.type_desc COLLATE DATABASE_DEFAULT+N' INDEX '+QUOTENAME(i.name)+N' ON '+t.q+N' ('+k.keys_sql+N')'
         +ISNULL(N' INCLUDE ('+inc.columns_sql+N')',N'')
         +ISNULL(N' WHERE '+i.filter_definition,N'')
    END
    +CASE WHEN i.type IN (1,2) AND opts.settings<>N'' THEN N' WITH ('+opts.settings+N')' ELSE N'' END
    +N';'
    +CASE WHEN i.is_disabled=1 THEN NCHAR(10)+N'ALTER INDEX '+QUOTENAME(i.name)+N' ON '+t.q+N' DISABLE;' ELSE N'' END AS DDL
FROM sys.indexes i
CROSS APPLY (SELECT QUOTENAME(OBJECT_SCHEMA_NAME(i.object_id))+N'.'+QUOTENAME(OBJECT_NAME(i.object_id)) AS q) t
CROSS APPLY (SELECT CONCAT_WS(N', ',
    CASE WHEN i.fill_factor>0 THEN CONCAT('FILLFACTOR = ',i.fill_factor) END,
    CASE WHEN i.is_padded=1 THEN N'PAD_INDEX = ON' END,
    CASE WHEN i.ignore_dup_key=1 THEN N'IGNORE_DUP_KEY = ON' END,
    CASE WHEN i.allow_row_locks=0 THEN N'ALLOW_ROW_LOCKS = OFF' END,
    CASE WHEN i.allow_page_locks=0 THEN N'ALLOW_PAGE_LOCKS = OFF' END
) AS settings) opts
CROSS APPLY (
    SELECT STRING_AGG(CONVERT(nvarchar(max),QUOTENAME(COL_NAME(ic.object_id,ic.column_id)))
        +CASE WHEN ic.is_descending_key=1 THEN N' DESC' ELSE N' ASC' END,N', ')
        WITHIN GROUP (ORDER BY ic.key_ordinal) AS keys_sql
    FROM sys.index_columns ic
    WHERE ic.object_id=i.object_id AND ic.index_id=i.index_id AND ic.key_ordinal>0
) k
CROSS APPLY (
    SELECT STRING_AGG(CONVERT(nvarchar(max),QUOTENAME(COL_NAME(ic.object_id,ic.column_id))),N', ')
        WITHIN GROUP (ORDER BY ic.index_column_id) AS columns_sql
    FROM sys.index_columns ic
    WHERE ic.object_id=i.object_id AND ic.index_id=i.index_id AND ic.is_included_column=1
) inc
WHERE i.object_id=@id AND i.type IN (1,2,5,6) AND i.is_hypothetical=0 @filter
