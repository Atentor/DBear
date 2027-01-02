    SELECT c.column_id,CONVERT(nvarchar(max),N'    '+QUOTENAME(c.name)+N' ')+
        CASE WHEN c.default_object_id<>0 AND dc.definition IS NULL THEN NULL
             WHEN c.is_masked=1 AND mask.masking_function IS NULL THEN NULL
             WHEN c.is_computed=1 THEN N'AS '+cc.definition+
                CASE WHEN cc.is_persisted=1 THEN N' PERSISTED' ELSE N'' END
                +CASE WHEN cc.is_persisted=1 AND c.is_nullable=0 THEN N' NOT NULL' ELSE N'' END
        ELSE
            CASE WHEN t.is_user_defined=1 THEN QUOTENAME(SCHEMA_NAME(t.schema_id))+N'.'+QUOTENAME(t.name)
                WHEN t.name IN ('binary','varbinary','char','varchar','nchar','nvarchar') THEN
                    CONCAT(t.name,N'(',CASE WHEN c.max_length=-1 THEN 'max' ELSE CONVERT(varchar(10),c.max_length / CASE WHEN t.name IN ('nchar','nvarchar') THEN 2 ELSE 1 END) END,N')')
                WHEN t.name IN ('numeric','decimal') THEN CONCAT(t.name,N'(',c.precision,N',',c.scale,N')')
                WHEN t.name IN ('datetime2','time','datetimeoffset') THEN CONCAT(t.name,N'(',c.scale,N')')
                ELSE t.name END
            +ISNULL(N' COLLATE '+c.collation_name,N'')
            +CASE WHEN c.is_identity=1 THEN CONCAT(N' IDENTITY(',CONVERT(nvarchar(50),ic.seed_value),N',',CONVERT(nvarchar(50),ic.increment_value),N')') ELSE N'' END
            +CASE WHEN ic.is_not_for_replication=1 THEN N' NOT FOR REPLICATION' ELSE N'' END
            +CASE WHEN c.is_rowguidcol=1 THEN N' ROWGUIDCOL' ELSE N'' END
            +CASE WHEN c.is_sparse=1 THEN N' SPARSE' ELSE N'' END
            +CASE WHEN c.is_masked=1 THEN N' MASKED WITH (FUNCTION = '''+REPLACE(mask.masking_function COLLATE DATABASE_DEFAULT,N'''',N'''''')+N''')' ELSE N'' END
            +CASE WHEN c.is_nullable=1 THEN N' NULL' ELSE N' NOT NULL' END
            +ISNULL(N' CONSTRAINT '+QUOTENAME(dc.name)+N' DEFAULT '+dc.definition,N'')
        END AS line
    FROM sys.columns c LEFT JOIN sys.types t ON t.user_type_id=c.user_type_id
    LEFT JOIN sys.identity_columns ic ON ic.object_id=c.object_id AND ic.column_id=c.column_id
    LEFT JOIN sys.computed_columns cc ON cc.object_id=c.object_id AND cc.column_id=c.column_id
    LEFT JOIN sys.masked_columns mask ON mask.object_id=c.object_id AND mask.column_id=c.column_id
    LEFT JOIN sys.default_constraints dc ON dc.object_id=c.default_object_id
    WHERE c.object_id=@id
