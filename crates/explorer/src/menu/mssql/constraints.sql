SELECT 3 AS step,c.name,
    CONVERT(nvarchar(max),N'ALTER TABLE ')+t.q
    +CASE WHEN c.is_not_trusted=1 THEN N' WITH NOCHECK' ELSE N' WITH CHECK' END
    +N' ADD CONSTRAINT '+QUOTENAME(c.name)+N' CHECK '
    +CASE WHEN c.is_not_for_replication=1 THEN N'NOT FOR REPLICATION ' ELSE N'' END+c.definition+N';'
    +CASE WHEN c.is_disabled=1 THEN NCHAR(10)+N'ALTER TABLE '+t.q+N' NOCHECK CONSTRAINT '+QUOTENAME(c.name)+N';' ELSE N'' END AS DDL
FROM sys.check_constraints c
CROSS APPLY (SELECT QUOTENAME(OBJECT_SCHEMA_NAME(c.parent_object_id))+N'.'+QUOTENAME(OBJECT_NAME(c.parent_object_id)) AS q) t
WHERE c.parent_object_id=@id
UNION ALL
SELECT 4,f.name,CONVERT(nvarchar(max),N'ALTER TABLE ')+t.q
    +CASE WHEN f.is_not_trusted=1 THEN N' WITH NOCHECK' ELSE N' WITH CHECK' END
    +N' ADD CONSTRAINT '+QUOTENAME(f.name)+N' FOREIGN KEY ('+k.src_cols+N') REFERENCES '
    +QUOTENAME(OBJECT_SCHEMA_NAME(f.referenced_object_id))+N'.'+QUOTENAME(OBJECT_NAME(f.referenced_object_id))
    +N' ('+k.dst_cols+N') ON DELETE '+REPLACE(f.delete_referential_action_desc COLLATE DATABASE_DEFAULT,'_',' ')
    +N' ON UPDATE '+REPLACE(f.update_referential_action_desc COLLATE DATABASE_DEFAULT,'_',' ')
    +CASE WHEN f.is_not_for_replication=1 THEN N' NOT FOR REPLICATION' ELSE N'' END+N';'
    +CASE WHEN f.is_disabled=1 THEN NCHAR(10)+N'ALTER TABLE '+t.q+N' NOCHECK CONSTRAINT '+QUOTENAME(f.name)+N';' ELSE N'' END
FROM sys.foreign_keys f
CROSS APPLY (SELECT QUOTENAME(OBJECT_SCHEMA_NAME(f.parent_object_id))+N'.'+QUOTENAME(OBJECT_NAME(f.parent_object_id)) AS q) t
CROSS APPLY (
    SELECT STRING_AGG(CONVERT(nvarchar(max),QUOTENAME(COL_NAME(x.parent_object_id,x.parent_column_id))),N', ')
            WITHIN GROUP (ORDER BY x.constraint_column_id) AS src_cols,
        STRING_AGG(CONVERT(nvarchar(max),QUOTENAME(COL_NAME(x.referenced_object_id,x.referenced_column_id))),N', ')
            WITHIN GROUP (ORDER BY x.constraint_column_id) AS dst_cols
    FROM sys.foreign_key_columns x WHERE x.constraint_object_id=f.object_id
) k
WHERE f.parent_object_id=@id
UNION ALL
SELECT 0,d.name,N'ALTER TABLE '+QUOTENAME(OBJECT_SCHEMA_NAME(d.parent_object_id))+N'.'+QUOTENAME(OBJECT_NAME(d.parent_object_id))
    +N' ADD CONSTRAINT '+QUOTENAME(d.name)+N' DEFAULT '+d.definition+N' FOR '+QUOTENAME(COL_NAME(d.parent_object_id,d.parent_column_id))+N';'
FROM sys.default_constraints d WHERE d.parent_object_id=@id
