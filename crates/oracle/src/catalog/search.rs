//! The navigator already has object identities. Only find parents of matching
//! children here. Details (including LONG defaults) are fetched on visibility.
use super::{Catalog, CatalogReader, Result};
use database::SearchParents;

fn sources(own: bool) -> [(&'static str, &'static str); 4] {
    [
        if own {
            (
                "USER_TAB_COLS · pesquisa",
                "SELECT DISTINCT USER, table_name FROM sys.user_tab_cols WHERE hidden_column = 'NO' AND INSTR(LOWER(column_name), :1) > 0 AND USER IN ({owners})",
            )
        } else {
            (
                "ALL_TAB_COLS · pesquisa",
                "SELECT DISTINCT owner, table_name FROM sys.all_tab_cols WHERE hidden_column = 'NO' AND INSTR(LOWER(column_name), :1) > 0 AND owner IN ({owners})",
            )
        },
        if own {
            (
                "USER_PROCEDURES · pesquisa",
                "SELECT DISTINCT USER, object_name FROM sys.user_procedures WHERE INSTR(LOWER(procedure_name), :1) > 0 AND USER IN ({owners})",
            )
        } else {
            (
                "ALL_PROCEDURES · pesquisa",
                "SELECT DISTINCT owner, object_name FROM sys.all_procedures WHERE INSTR(LOWER(procedure_name), :1) > 0 AND owner IN ({owners})",
            )
        },
        // The index or trigger may belong to a different user than the table.
        (
            "ALL_INDEXES · pesquisa",
            "SELECT DISTINCT table_owner, table_name FROM sys.all_indexes WHERE INSTR(LOWER(index_name), :1) > 0 AND owner = table_owner AND table_owner IN ({owners})",
        ),
        (
            "ALL_TRIGGERS · pesquisa",
            "SELECT DISTINCT table_owner, table_name FROM sys.all_triggers WHERE table_name IS NOT NULL AND INSTR(LOWER(trigger_name), :1) > 0 AND owner = table_owner AND table_owner IN ({owners})",
        ),
    ]
}

fn binds(count: usize) -> String {
    (2..=count + 1)
        .map(|n| format!(":{n}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn constraints(own: bool) -> (&'static str, &'static str) {
    if own {
        ("USER_CONSTRAINTS · pesquisa", "sys.user_constraints")
    } else {
        ("ALL_CONSTRAINTS · pesquisa", "sys.all_constraints")
    }
}

pub(super) fn populate(
    reader: CatalogReader<'_>,
    catalog: &mut Catalog,
    owners: &[String],
    needle: &str,
) -> Result<()> {
    // No identifier or displayed reference label can reach this size. Avoid
    // binding a LONG on pre-12c servers when the user pastes a large string.
    if needle.is_empty() || needle.len() > 4000 {
        return Ok(());
    }
    let hits = catalog.search_parents.get_or_insert_default();
    let mut references = SearchParents::new();
    let (own, others): (Vec<_>, Vec<_>) = owners
        .iter()
        .map(String::as_str)
        .partition(|owner| *owner == reader.user);
    for group in own.chunks(1).chain(others.chunks(32)) {
        let own = group[0] == reader.user;
        let owners = binds(group.len());
        let mut args = vec![needle];
        args.extend_from_slice(group);
        for (label, sql) in sources(own) {
            for row in reader.query(label, &sql.replace("{owners}", &owners), &args)? {
                let row = row?;
                hits.entry(row.get(0)?).or_default().insert(row.get(1)?);
            }
        }
        // Search the exact reverse-FK label as well as the constraint name.
        // Resolve only matching keys instead of self-joining ALL_CONSTRAINTS.
        let (label, view) = constraints(own);
        let sql = format!(
            "SELECT owner, table_name, constraint_name, r_owner, r_constraint_name
            FROM {view}
            WHERE INSTR(LOWER(CASE WHEN constraint_type = 'R'
              THEN owner || '.' || table_name || ' · ' || constraint_name
              ELSE constraint_name END), :1) > 0 AND owner IN ({owners})"
        );
        for row in reader.query(label, &sql, &args)? {
            let row = row?;
            if row.get::<String>(2)?.to_lowercase().contains(needle) {
                hits.entry(row.get(0)?).or_default().insert(row.get(1)?);
            }
            if let (Some(owner), Some(key)) = (row.get(3)?, row.get(4)?) {
                references.entry(owner).or_default().insert(key);
            }
        }
    }
    for owner in owners {
        let Some(keys) = references.remove(owner) else {
            continue;
        };
        let (label, view) = constraints(owner == reader.user);
        let keys = keys.iter().map(String::as_str).collect::<Vec<_>>();
        for batch in keys.chunks(256) {
            let sql = format!(
                "SELECT DISTINCT table_name FROM {view} WHERE owner = :1 AND constraint_name IN ({})",
                binds(batch.len())
            );
            let mut args = vec![owner.as_str()];
            args.extend_from_slice(batch);
            for row in reader.query(label, &sql, &args)? {
                hits.entry(owner.clone()).or_default().insert(row?.get(0)?);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_child_filters_bind_names_and_keep_cross_owner_objects() {
        assert_eq!(binds(1), ":2");
        assert_eq!(binds(3), ":2,:3,:4");
        for own in [false, true] {
            for (_, sql) in sources(own) {
                assert!(sql.contains("INSTR(LOWER(") && sql.contains(":1"));
                assert!(sql.contains("IN ({owners})"));
                assert!(!sql.contains("data_default") && !sql.contains("FETCH FIRST"));
                if sql.contains("table_owner") {
                    assert!(sql.contains("sys.all_"));
                } else {
                    assert_eq!(sql.contains("sys.user_"), own);
                }
            }
        }
    }
}
