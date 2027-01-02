//! Dialect settings used by highlighting, identifier resolution and completion.
use database::Engine;

#[rustfmt::skip]
const MYSQL_KEYWORDS: &[&str] = &[
    "ACCESSIBLE", "ADD", "AFTER", "AGAINST", "ALGORITHM", "ALL", "ALTER", "ANALYZE", "AND", "AS",
    "ASC", "ASENSITIVE", "AT", "AUTO_INCREMENT", "BEFORE", "BEGIN", "BETWEEN", "BOTH", "BY",
    "CALL", "CASCADE", "CASCADED", "CASE", "CHANGE", "CHARACTER", "CHARSET", "CHECK", "CLOSE",
    "COLLATE", "COLUMN", "COLUMNS", "COMMENT", "COMMIT", "CONDITION", "CONNECTION", "CONSISTENT",
    "CONSTRAINT", "CONTINUE", "CONVERT", "CREATE", "CROSS", "CUBE", "CUME_DIST", "CURRENT",
    "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER", "CURSOR", "DATABASE",
    "DATABASES", "DAY", "DEALLOCATE", "DECLARE", "DEFAULT", "DEFINER", "DELAYED", "DELETE",
    "DELIMITER", "DESC", "DESCRIBE", "DETERMINISTIC", "DIAGNOSTICS", "DISTINCT", "DISTINCTROW",
    "DIV", "DO", "DROP", "DUAL", "DUPLICATE", "EACH", "ELSE", "ELSEIF", "EMPTY", "ENCLOSED", "END",
    "ENGINE", "ENGINES", "ESCAPE", "ESCAPED", "EVENT", "EVENTS", "EVERY", "EXCEPT", "EXECUTE",
    "EXISTS", "EXIT", "EXPLAIN", "FALSE", "FETCH", "FIELDS", "FIRST", "FLUSH", "FOR", "FORCE",
    "FOREIGN", "FORMAT", "FROM", "FULLTEXT", "FUNCTION", "GENERATED", "GET", "GLOBAL", "GRANT",
    "GRANTS", "GROUP", "GROUPING", "GROUPS", "HANDLER", "HAVING", "HIGH_PRIORITY", "HOUR", "IF",
    "IGNORE", "IN", "INDEX", "INDEXES", "INFILE", "INNER", "INOUT", "INSENSITIVE", "INSERT",
    "INTERSECT", "INTERVAL", "INTO", "INVOKER", "IO_AFTER_GTIDS", "IO_BEFORE_GTIDS", "IS",
    "ISOLATION", "ITERATE", "JOIN", "KEY", "KEYS", "KILL", "LATERAL", "LEADING", "LEAVE", "LEFT",
    "LEVEL", "LIKE", "LIMIT", "LINES", "LOAD", "LOCAL", "LOCALTIME", "LOCALTIMESTAMP", "LOCK",
    "LOCKED", "LOOP", "LOW_PRIORITY", "MASTER", "MATCH", "MAXVALUE", "MINUTE", "MOD", "MODIFIES",
    "MODIFY", "MONTH", "NATURAL", "NEW", "NEXT", "NO", "NONE", "NOT", "NOWAIT",
    "NO_WRITE_TO_BINLOG", "NULL", "NULLS", "OF", "OFFSET", "OLD", "ON", "ONLY", "OPEN", "OPTIMIZE",
    "OPTION", "OPTIONALLY", "OR", "ORDER", "OUT", "OUTER", "OUTFILE", "OVER", "PARTITION",
    "PARTITIONS", "PERSIST", "PERSIST_ONLY", "PLUGINS", "PRECEDES", "PRECISION", "PREPARE",
    "PRIMARY", "PRIVILEGES", "PROCEDURE", "PROCESSLIST", "PURGE", "RANGE", "READ", "READS",
    "READ_WRITE", "RECURSIVE", "REFERENCES", "REGEXP", "RELAYLOG", "RELEASE", "RENAME", "REPAIR",
    "REPEAT", "REPEATABLE", "REPLACE", "REPLICA", "REPLICAS", "REPLICATION", "REQUIRE", "RESET",
    "RESIGNAL", "RESTRICT", "RETURN", "RETURNS", "REVOKE", "RIGHT", "RLIKE", "ROLE", "ROLLBACK",
    "ROLLUP", "ROW", "ROWS", "SAVEPOINT", "SCHEDULE", "SCHEMA", "SCHEMAS", "SECOND", "SECURITY",
    "SELECT", "SENSITIVE", "SEPARATOR", "SERIALIZABLE", "SESSION", "SET", "SHARE", "SHOW",
    "SIGNAL", "SKIP", "SLAVE", "SNAPSHOT", "SOME", "SOURCE", "SPATIAL", "SPECIFIC", "SQL",
    "SQLEXCEPTION", "SQLSTATE", "SQLWARNING", "SQL_BIG_RESULT", "SQL_CALC_FOUND_ROWS",
    "SQL_NO_CACHE", "SQL_SMALL_RESULT", "SSL", "START", "STATUS", "STOP", "STORED",
    "STRAIGHT_JOIN", "SYSTEM", "TABLE", "TABLES", "TABLESPACE", "TEMPORARY", "TERMINATED", "THEN",
    "TO", "TRAILING", "TRANSACTION", "TRIGGER", "TRIGGERS", "TRUE", "TRUNCATE", "UNBOUNDED",
    "UNDO", "UNION", "UNIQUE", "UNLOCK", "UNTIL", "UPDATE", "USAGE", "USE", "USER", "USERS",
    "USING", "UTC_DATE", "UTC_TIME", "UTC_TIMESTAMP", "VALUE", "VALUES", "VARIABLES", "VIEW",
    "VIRTUAL", "WARNINGS", "WHEN", "WHERE", "WHILE", "WINDOW", "WITH", "WITHOUT", "WORK", "WRITE",
    "XOR",
];

#[rustfmt::skip]
const MYSQL_TYPES: &[&str] = &[
    "BIGINT", "BINARY", "BIT", "BLOB", "BOOL", "BOOLEAN", "CHAR", "DATE", "DATETIME", "DEC",
    "DECIMAL", "DOUBLE", "ENUM", "FIXED", "FLOAT", "FLOAT4", "FLOAT8", "GEOMETRY",
    "GEOMETRYCOLLECTION", "INT", "INT1", "INT2", "INT3", "INT4", "INT8", "INTEGER", "JSON",
    "LINESTRING", "LONGBLOB", "LONGTEXT", "MEDIUMBLOB", "MEDIUMINT", "MEDIUMTEXT",
    "MULTILINESTRING", "MULTIPOINT", "MULTIPOLYGON", "NCHAR", "NUMERIC", "NVARCHAR", "POINT",
    "POLYGON", "REAL", "SERIAL", "SIGNED", "SMALLINT", "TEXT", "TIME", "TIMESTAMP", "TINYBLOB",
    "TINYINT", "TINYTEXT", "UNSIGNED", "VARBINARY", "VARCHAR", "VARCHARACTER", "YEAR", "ZEROFILL",
];

#[rustfmt::skip]
const MYSQL_FUNCTIONS: &[&str] = &[
    "ABS", "ACOS", "ADDDATE", "ADDTIME", "ANY_VALUE", "ASCII", "ASIN", "ATAN", "ATAN2", "AVG",
    "BENCHMARK", "BIN", "BIN_TO_UUID", "BIT_AND", "BIT_COUNT", "BIT_LENGTH", "BIT_OR", "BIT_XOR",
    "CAST", "CEIL", "CEILING", "CHARACTER_LENGTH", "CHAR_LENGTH", "COALESCE", "COERCIBILITY",
    "COLLATION", "CONCAT", "CONCAT_WS", "CONNECTION_ID", "CONV", "COS", "COT", "COUNT", "CRC32",
    "CURDATE", "CURTIME", "DATEDIFF", "DATE_ADD", "DATE_FORMAT", "DATE_SUB", "DAYNAME",
    "DAYOFMONTH", "DAYOFWEEK", "DAYOFYEAR", "DEGREES", "DENSE_RANK", "ELT", "EXP", "EXPORT_SET",
    "EXTRACT", "FIELD", "FIND_IN_SET", "FIRST_VALUE", "FLOOR", "FOUND_ROWS", "FROM_BASE64",
    "FROM_DAYS", "FROM_UNIXTIME", "GET_FORMAT", "GET_LOCK", "GREATEST", "GROUP_CONCAT", "HEX",
    "IFNULL", "INET6_ATON", "INET6_NTOA", "INET_ATON", "INET_NTOA", "INSTR", "ISNULL",
    "IS_FREE_LOCK", "IS_UUID", "JSON_ARRAY", "JSON_ARRAYAGG", "JSON_ARRAY_APPEND",
    "JSON_ARRAY_INSERT", "JSON_CONTAINS", "JSON_CONTAINS_PATH", "JSON_DEPTH", "JSON_EXTRACT",
    "JSON_INSERT", "JSON_KEYS", "JSON_LENGTH", "JSON_MERGE_PATCH", "JSON_MERGE_PRESERVE",
    "JSON_OBJECT", "JSON_OBJECTAGG", "JSON_OVERLAPS", "JSON_PRETTY", "JSON_QUOTE", "JSON_REMOVE",
    "JSON_REPLACE", "JSON_SCHEMA_VALID", "JSON_SCHEMA_VALIDATION_REPORT", "JSON_SEARCH",
    "JSON_SET", "JSON_STORAGE_FREE", "JSON_STORAGE_SIZE", "JSON_TABLE", "JSON_TYPE",
    "JSON_UNQUOTE", "JSON_VALID", "JSON_VALUE", "LAG", "LAST_DAY", "LAST_INSERT_ID", "LAST_VALUE",
    "LCASE", "LEAD", "LEAST", "LENGTH", "LN", "LOCATE", "LOG", "LOG10", "LOG2", "LOWER", "LPAD",
    "LTRIM", "MAKEDATE", "MAKETIME", "MAX", "MID", "MIN", "MONTHNAME", "NOW", "NTH_VALUE", "NTILE",
    "NULLIF", "OCT", "OCTET_LENGTH", "ORD", "PERCENT_RANK", "PERIOD_ADD", "PERIOD_DIFF", "PI",
    "POSITION", "POW", "POWER", "QUARTER", "RADIANS", "RAND", "RANDOM_BYTES", "RANK",
    "REGEXP_INSTR", "REGEXP_LIKE", "REGEXP_REPLACE", "REGEXP_SUBSTR", "RELEASE_LOCK", "REVERSE",
    "ROUND", "ROW_COUNT", "ROW_NUMBER", "RPAD", "RTRIM", "SEC_TO_TIME", "SHA2", "SIGN", "SIN",
    "SOUNDEX", "SPACE", "SQRT", "STD", "STDDEV", "STDDEV_POP", "STDDEV_SAMP", "STRCMP",
    "STR_TO_DATE", "ST_AREA", "ST_ASGEOJSON", "ST_ASTEXT", "ST_CONTAINS", "ST_DISTANCE",
    "ST_DISTANCE_SPHERE", "ST_GEOMFROMTEXT", "ST_INTERSECTS", "ST_SRID", "ST_X", "ST_Y", "SUBDATE",
    "SUBSTR", "SUBSTRING", "SUBSTRING_INDEX", "SUBTIME", "SUM", "SYSDATE", "SYSTEM_USER", "TAN",
    "TIMEDIFF", "TIMESTAMPADD", "TIMESTAMPDIFF", "TIME_FORMAT", "TIME_TO_SEC", "TO_BASE64",
    "TO_DAYS", "TRIM", "UCASE", "UNHEX", "UNIX_TIMESTAMP", "UPPER", "UUID", "UUID_SHORT",
    "UUID_TO_BIN", "VARIANCE", "VAR_POP", "VAR_SAMP", "VERSION", "WEEK", "WEEKDAY", "WEEKOFYEAR",
    "YEARWEEK",
];

pub fn mysql_type(upper: &str) -> bool {
    MYSQL_TYPES.binary_search(&upper).is_ok()
}

pub fn mysql_builtins() -> impl Iterator<Item = &'static str> {
    MYSQL_FUNCTIONS.iter().chain(MYSQL_TYPES).copied()
}

#[rustfmt::skip]
const ORACLE_KEYWORDS: &[&str] = &[
    "ACCESS", "ADD", "ALL", "ALTER", "ANALYZE", "AND", "ANY", "AS", "ASC", "AT", "AUDIT", "AUTHID",
    "BEGIN", "BETWEEN", "BODY", "BULK", "BY", "CALL", "CASCADE", "CASE", "CAST", "CHECK", "CLOSE",
    "CLUSTER", "COLLECT", "COLUMN", "COMMENT", "COMMIT", "COMPILE", "COMPRESS", "CONNECT",
    "CONSTANT", "CONSTRAINT", "CONSTRAINTS", "CONTINUE", "CREATE", "CROSS", "CURRENT",
    "CURRENT_DATE", "CURRENT_SCHEMA", "CURRENT_TIMESTAMP", "CURRENT_USER", "CURSOR", "CYCLE",
    "DATABASE", "DAY", "DBTIMEZONE", "DECLARE", "DEFAULT", "DEFERRABLE", "DEFERRED", "DELETE",
    "DESC", "DESCRIBE", "DETERMINISTIC", "DISTINCT", "DROP", "EACH", "EDITIONABLE", "ELSE",
    "ELSIF", "END", "ESCAPE", "EXCEPTION", "EXCEPTIONS", "EXCLUDE", "EXCLUSIVE", "EXECUTE",
    "EXISTS", "EXIT", "EXPLAIN", "EXTERNAL", "FALSE", "FETCH", "FIRST", "FOR", "FORALL", "FORCE",
    "FOREIGN", "FROM", "FULL", "FUNCTION", "GENERATED", "GLOBAL", "GOTO", "GRANT", "GROUP",
    "HAVING", "HIERARCHY", "HOUR", "IDENTIFIED", "IDENTITY", "IF", "IMMEDIATE", "IN", "INCREMENT",
    "INDEX", "INDICATOR", "INITIAL", "INITIALLY", "INNER", "INSERT", "INTERSECT", "INTO", "IS",
    "ISOLATION", "JOIN", "KEEP", "KEY", "LAST", "LATERAL", "LEFT", "LEVEL", "LIKE", "LINK",
    "LOCAL", "LOCALTIMESTAMP", "LOCK", "LOOP", "MATCHED", "MATERIALIZED", "MAXEXTENTS", "MEMBER",
    "MERGE", "MINUS", "MINUTE", "MODEL", "MODIFY", "MONTH", "NATURAL", "NEXT", "NO", "NOAUDIT",
    "NOCACHE", "NOCOMPRESS", "NOCOPY", "NOCYCLE", "NONEDITIONABLE", "NOT", "NOWAIT", "NULL",
    "NULLS", "OF", "OFFSET", "ON", "ONLINE", "ONLY", "OPEN", "OPTION", "OR", "ORDER", "OTHERS",
    "OUT", "OUTER", "OVER", "PACKAGE", "PARALLEL", "PARTITION", "PERCENT", "PIPE", "PIPELINED",
    "PIVOT", "PLAN", "PRAGMA", "PRIMARY", "PRIOR", "PRIVATE", "PROCEDURE", "PUBLIC", "PURGE",
    "RAISE", "RANGE", "READ", "RECORD", "REF", "REFERENCES", "REFRESH", "RENAME", "REPLACE",
    "RESTRICT", "RESULT_CACHE", "RETURN", "RETURNING", "REVERSE", "REVOKE", "RIGHT", "ROLE",
    "ROLLBACK", "ROW", "ROWNUM", "ROWS", "ROWTYPE", "SAMPLE", "SAVE", "SAVEPOINT", "SCHEMA",
    "SECOND", "SELECT", "SEQUENCE", "SESSION", "SESSIONTIMEZONE", "SET", "SHARE", "SIBLINGS",
    "SIZE", "SKIP", "SOME", "START", "STARTUP", "SUBTYPE", "SUCCESSFUL", "SYNONYM", "SYSDATE",
    "SYSTIMESTAMP", "TABLE", "TABLESPACE", "TEMPORARY", "THEN", "TIME", "TO", "TRANSACTION",
    "TRIGGER", "TRUE", "TRUNCATE", "TYPE", "UID", "UNION", "UNIQUE", "UNLIMITED", "UNPIVOT",
    "UPDATE", "USER", "USING", "VALIDATE", "VALUE", "VALUES", "VARIABLE", "VIEW", "VIRTUAL",
    "WHEN", "WHENEVER", "WHERE", "WHILE", "WINDOW", "WITH", "WITHOUT", "WRITE", "YEAR", "ZONE",
];

#[rustfmt::skip]
const ORACLE_TYPES: &[&str] = &[
    "BFILE", "BINARY_DOUBLE", "BINARY_FLOAT", "BINARY_INTEGER", "BLOB", "BOOLEAN", "CHAR",
    "CHARACTER", "CLOB", "DATE", "DEC", "DECIMAL", "DOUBLE", "FLOAT", "INT", "INTEGER", "INTERVAL",
    "JSON", "LONG", "NATURALN", "NCHAR", "NCLOB", "NUMBER", "NUMERIC", "NVARCHAR2", "PLS_INTEGER",
    "POSITIVE", "RAW", "REAL", "ROWID", "SIGNTYPE", "SIMPLE_INTEGER", "SMALLINT", "TIMESTAMP",
    "UROWID", "VARCHAR", "VARCHAR2", "VECTOR", "XMLTYPE",
];

#[rustfmt::skip]
const ORACLE_FUNCTIONS: &[&str] = &[
    "ABS", "ADD_MONTHS", "ASCII", "AVG", "CEIL", "CHR", "COALESCE", "CONCAT", "CONVERT", "COUNT",
    "DBMS_OUTPUT", "DECODE", "DENSE_RANK", "DUMP", "EXTRACT", "FIRST_VALUE", "FLOOR", "GREATEST",
    "INITCAP", "INSTR", "JSON_ARRAY", "JSON_OBJECT", "JSON_QUERY", "JSON_VALUE", "LAG", "LAST_DAY",
    "LAST_VALUE", "LEAD", "LEAST", "LENGTH", "LENGTHB", "LISTAGG", "LOWER", "LPAD", "LTRIM", "MAX",
    "MIN", "MOD", "MONTHS_BETWEEN", "NEXT_DAY", "NULLIF", "NVL", "NVL2", "RAISE_APPLICATION_ERROR",
    "RANK", "REGEXP_INSTR", "REGEXP_LIKE", "REGEXP_REPLACE", "REGEXP_SUBSTR", "ROUND",
    "ROW_NUMBER", "RPAD", "RTRIM", "SIGN", "SQRT", "SUBSTR", "SUBSTRB", "SUM", "SYS_CONTEXT",
    "SYS_GUID", "TO_CHAR", "TO_CLOB", "TO_DATE", "TO_NUMBER", "TO_TIMESTAMP", "TO_TIMESTAMP_TZ",
    "TRANSLATE", "TRIM", "TRUNC", "UPPER",
];

pub fn keywords(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::PostgreSql => crate::KEYWORDS,
        Engine::Oracle => ORACLE_KEYWORDS,
        Engine::MySql => MYSQL_KEYWORDS,
    }
}

/// Filter by length and final letter before copying and comparing a name
/// against the keyword list. This matters on broad catalog completions.
const fn endings(words: &[&str]) -> [u128; 32] {
    let mut masks = [0; 32];
    let mut i = 0;
    while i < words.len() {
        let bytes = words[i].as_bytes();
        masks[bytes.len() - 1] |= 1 << bytes[bytes.len() - 1];
        i += 1;
    }
    masks
}

pub fn keyword(engine: Engine, raw: &str) -> bool {
    const PG: [u128; 32] = endings(crate::KEYWORDS);
    const ORACLE: [u128; 32] = endings(ORACLE_KEYWORDS);
    const MYSQL: [u128; 32] = endings(MYSQL_KEYWORDS);
    let masks = match engine {
        Engine::PostgreSql => &PG,
        Engine::Oracle => &ORACLE,
        Engine::MySql => &MYSQL,
    };
    let Some(last) = raw.as_bytes().last() else {
        return false;
    };
    if raw.len() > masks.len()
        || !last.is_ascii()
        || masks[raw.len() - 1] & (1 << last.to_ascii_uppercase()) == 0
    {
        return false;
    }
    // All keywords are short ASCII words. Avoid allocating one uppercase
    // String for each candidate table in a broad completion request.
    let mut bytes = [0u8; 32];
    let buf = &mut bytes[..raw.len()];
    buf.copy_from_slice(raw.as_bytes());
    buf.make_ascii_uppercase();
    keywords(engine)
        .binary_search_by(|word| word.as_bytes().cmp(buf))
        .is_ok()
}

// PL/pgSQL vocabulary used by the editor without reserving these names
// in plain SELECTs or changing relation detection and completion.
pub(super) fn procedural_keyword(raw: &str) -> bool {
    raw.len() <= 20
        && matches!(
            raw.to_ascii_uppercase().as_str(),
            "LOOP"
                | "EXIT"
                | "RETURN"
                | "ELSIF"
                | "ELSEIF"
                | "WHILE"
                | "CONTINUE"
                | "PERFORM"
                | "FOREACH"
                | "NOTICE"
                | "OTHERS"
                | "CONSTANT"
                | "REVERSE"
                | "GET"
                | "DIAGNOSTICS"
                | "STACKED"
                | "STRICT"
                | "QUERY"
                | "SLICE"
                | "ASSERT"
                | "CURSOR"
                | "OPEN"
                | "CLOSE"
                | "MOVE"
                | "ALIAS"
                | "ROWTYPE"
                | "SQLSTATE"
                | "WARNING"
                | "INFO"
                | "DEBUG"
                | "LOG"
                | "DETAIL"
                | "HINT"
                | "ERRCODE"
                | "MESSAGE"
        )
}
pub fn oracle_type(upper: &str) -> bool {
    ORACLE_TYPES.binary_search(&upper).is_ok()
}

pub fn oracle_builtins() -> impl Iterator<Item = &'static str> {
    ORACLE_FUNCTIONS.iter().chain(ORACLE_TYPES).copied()
}

#[cfg(test)]
#[test]
fn dialect_lists_are_sorted() {
    for list in [
        ORACLE_KEYWORDS,
        ORACLE_TYPES,
        ORACLE_FUNCTIONS,
        MYSQL_KEYWORDS,
        MYSQL_TYPES,
        MYSQL_FUNCTIONS,
    ] {
        assert!(list.windows(2).all(|pair| pair[0] < pair[1]));
    }
    for engine in Engine::ALL {
        for &word in keywords(engine) {
            assert!(keyword(engine, word));
            assert!(keyword(engine, &word.to_ascii_lowercase()));
        }
        for name in [
            "",
            "tabela_5",
            "órgão",
            "SELECT1",
            "tiny🐻",
            &"x".repeat(33),
        ] {
            assert!(!keyword(engine, name));
        }
    }
}
