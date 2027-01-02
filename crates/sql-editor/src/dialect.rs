//! Dialect settings used by highlighting, identifier resolution and completion.
use database::Engine;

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
    let masks = match engine {
        Engine::PostgreSql => &PG,
        Engine::Oracle => &ORACLE,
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
fn oracle_lists_are_sorted() {
    for list in [ORACLE_KEYWORDS, ORACLE_TYPES, ORACLE_FUNCTIONS] {
        assert!(list.windows(2).all(|pair| pair[0] < pair[1]));
    }
    for engine in [Engine::PostgreSql, Engine::Oracle] {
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
