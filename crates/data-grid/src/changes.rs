use database::{GridBatch, GridChange, GridSaved, GridTarget, ResultSet};
use std::collections::{BTreeMap, BTreeSet};

enum Edit {
    // A new cell not in "assigned" is DEFAULT, even for a column without a default.
    Insert {
        assigned: BTreeSet<usize>,
    },
    // Untouched values stay in the result, even when a row is marked for deletion.
    Existing {
        original: Vec<(usize, Option<String>)>,
        deleted: bool,
    },
}

/// Indexed by physical result row, never by display position after a sort/filter.
#[derive(Default)]
pub(super) struct Changes(BTreeMap<usize, Edit>);

impl Changes {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn counts(&self) -> [usize; 3] {
        let mut counts = [0; 3];
        for edit in self.0.values() {
            counts[match edit {
                Edit::Insert { .. } => 0,
                Edit::Existing { deleted: false, .. } => 1,
                Edit::Existing { deleted: true, .. } => 2,
            }] += 1;
        }
        counts
    }

    // Format only visible rows. Include edits hidden by local filters and use the
    // original key when the edit itself changes the identity.
    pub fn preview(
        &self,
        set: &ResultSet,
        target: &GridTarget,
        range: std::ops::Range<usize>,
    ) -> Vec<(usize, String)> {
        fn render(v: &Option<String>) -> String {
            v.as_ref().map_or_else(
                || "NULL".to_string(),
                |s| {
                    let mut it = s.chars();
                    let prefix: String = it.by_ref().take(100).collect();
                    format!("{prefix:?}{}", if it.next().is_some() { "…" } else { "" })
                },
            )
        }
        self.0
            .iter()
            .skip(range.start)
            .take(range.len())
            .map(|(&i, edit)| {
                let row = &set.rows[i];
                let mut parts = Vec::new();
                match edit {
                    Edit::Insert { assigned } => {
                        parts.push(format!("Inserir #{}", i + 1));
                        for &col in assigned {
                            parts.push(format!("{} = {}", set.columns[col], render(&row[col])))
                        }
                        if assigned.is_empty() {
                            parts.push("DEFAULT".into());
                        }
                    }
                    Edit::Existing { original, deleted } => {
                        parts.push(format!(
                            "{} #{}",
                            if *deleted { "Excluir" } else { "Alterar" },
                            i + 1
                        ));
                        for (col, c) in target.columns.iter().enumerate().filter(|(_, c)| c.key) {
                            let v = original
                                .iter()
                                .find(|p| p.0 == col)
                                .map_or(&row[col], |p| &p.1);
                            parts.push(format!("{} = {}", c.name, render(v)));
                        }
                        if !deleted {
                            for (col, v) in original {
                                parts.push(format!(
                                    "{}  {} → {}",
                                    set.columns[*col],
                                    render(v),
                                    render(&row[*col])
                                ))
                            }
                        }
                    }
                }
                (i, parts.join("  ·  "))
            })
            .collect()
    }

    pub fn before(&self, set: &ResultSet, row: usize) -> Option<(Vec<Option<String>>, bool)> {
        let Edit::Existing { original, deleted } = self.0.get(&row)? else {
            return None;
        };
        let mut values = set.rows.get(row)?.clone();
        for (i, v) in original {
            values[*i].clone_from(v);
        }
        Some((values, *deleted))
    }

    pub fn added(&self, row: usize) -> bool {
        matches!(self.0.get(&row), Some(Edit::Insert { .. }))
    }

    pub fn deleted(&self, row: usize) -> bool {
        matches!(self.0.get(&row), Some(Edit::Existing { deleted: true, .. }))
    }

    pub fn default_value(&self, row: usize, col: usize) -> bool {
        matches!(self.0.get(&row), Some(Edit::Insert {assigned}) if !assigned.contains(&col))
    }

    pub fn changed(&self, row: usize, col: usize) -> bool {
        match self.0.get(&row) {
            Some(Edit::Insert { assigned }) => assigned.contains(&col),
            Some(Edit::Existing { original, .. }) => {
                original.binary_search_by_key(&col, |v| v.0).is_ok()
            }
            None => false,
        }
    }

    pub fn add(
        &mut self,
        set: &mut ResultSet,
        target: &GridTarget,
        duplicate: Option<usize>,
    ) -> usize {
        let index = set.rows.len();
        let mut values = vec![None; set.columns.len()];
        let mut assigned = BTreeSet::new();
        if let Some(row) = duplicate {
            for (col, field) in target.columns.iter().enumerate() {
                if !field.key && !field.generated && !self.default_value(row, col) {
                    values[col].clone_from(&set.rows[row][col]);
                    assigned.insert(col);
                }
            }
        }
        set.rows.push(values);
        self.0.insert(index, Edit::Insert { assigned });
        index
    }

    pub fn put(&mut self, set: &mut ResultSet, row: usize, col: usize, value: Option<String>) {
        let cell = &mut set.rows[row][col];
        let edit = self.0.entry(row).or_insert_with(|| Edit::Existing {
            original: Vec::with_capacity(1),
            deleted: false,
        });
        let previous = std::mem::replace(cell, value);
        match edit {
            Edit::Insert { assigned } => {
                assigned.insert(col);
            }
            Edit::Existing { original, deleted } => {
                match original.binary_search_by_key(&col, |v| v.0) {
                    Ok(i) if original[i].1 == *cell => {
                        original.remove(i);
                    }
                    Err(i) if previous != *cell => original.insert(i, (col, previous)),
                    _ => {}
                }
                if !*deleted && original.is_empty() {
                    self.0.remove(&row);
                }
            }
        }
    }

    pub fn reset_cell(&mut self, set: &mut ResultSet, row: usize, col: usize) {
        match self.0.get_mut(&row) {
            Some(Edit::Insert { assigned }) => {
                assigned.remove(&col);
                set.rows[row][col] = None;
            }
            Some(Edit::Existing { original, deleted }) => {
                if let Ok(i) = original.binary_search_by_key(&col, |v| v.0) {
                    set.rows[row][col] = original.remove(i).1;
                }
                if !*deleted && original.is_empty() {
                    self.0.remove(&row);
                }
            }
            _ => {}
        }
    }

    pub fn toggle_delete(&mut self, set: &mut ResultSet, row: usize) {
        if self.added(row) {
            // Additional result pages can follow an inserted row.
            self.0.remove(&row);
            set.rows.remove(row);
            let tail = self.0.split_off(&row);
            self.0
                .extend(tail.into_iter().map(|(r, edit)| (r - 1, edit)));
            return;
        }
        if let Edit::Existing { original, deleted } =
            self.0.entry(row).or_insert_with(|| Edit::Existing {
                original: Vec::new(),
                deleted: false,
            })
        {
            *deleted = !*deleted;
            if !*deleted && original.is_empty() {
                self.0.remove(&row);
            }
        }
    }

    pub fn revert(&mut self, set: &mut ResultSet) {
        for (row, edit) in std::mem::take(&mut self.0).into_iter().rev() {
            match edit {
                Edit::Insert { .. } => {
                    set.rows.remove(row);
                }
                Edit::Existing { original, .. } => {
                    for (col, value) in original {
                        set.rows[row][col] = value;
                    }
                }
            }
        }
    }

    pub fn batch(&self, set: &ResultSet, target: &GridTarget) -> GridBatch {
        let changes = self
            .0
            .iter()
            .map(|(&r, edit)| {
                let value = |&c: &usize| (c, set.rows[r][c].clone());
                match edit {
                    Edit::Insert { assigned } => GridChange::Insert {
                        values: assigned.iter().map(value).collect(),
                    },
                    Edit::Existing { original, deleted } => {
                        // The database still needs the complete pre-edit row for conflict checks.
                        let mut old = original.iter().peekable();
                        let before = set.rows[r]
                            .iter()
                            .enumerate()
                            .map(|(c, v)| old.next_if(|x| x.0 == c).map_or(v, |x| &x.1).clone())
                            .collect();
                        if *deleted {
                            GridChange::Delete { original: before }
                        } else {
                            GridChange::Update {
                                original: before,
                                values: original.iter().map(|(c, _)| value(c)).collect(),
                            }
                        }
                    }
                }
            })
            .collect();
        GridBatch {
            target: target.clone(),
            changes,
        }
    }

    pub fn apply(&mut self, set: &mut ResultSet, saved: GridSaved) -> bool {
        if saved.rows.len() != self.len()
            || self.0.keys().zip(&saved.rows).any(|(&i, row)| {
                row.is_none() != self.deleted(i)
                    || row
                        .as_ref()
                        .is_some_and(|cells| cells.len() != set.columns.len())
            })
        {
            return false;
        }
        for (r, values) in self.0.keys().copied().zip(saved.rows).rev() {
            match values {
                Some(values) => set.rows[r] = values,
                None => {
                    set.rows.remove(r);
                }
            }
        }
        self.0.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_row_keeps_only_the_original_of_the_edited_cell() {
        let mut set = ResultSet {
            rows: vec![vec![Some("x".repeat(4096)); 512]],
            ..Default::default()
        };
        let old = set.rows[0][365].as_ref().unwrap().as_ptr();
        let mut changes = Changes::default();
        changes.put(&mut set, 0, 365, None);
        let Edit::Existing { original, .. } = &changes.0[&0] else {
            unreachable!()
        };
        assert_eq!(original.len(), 1);
        assert_eq!(original[0].1.as_ref().unwrap().as_ptr(), old);
        changes.revert(&mut set);
        assert_eq!(set.rows[0][365].as_ref().unwrap().as_ptr(), old);
        changes.toggle_delete(&mut set, 0);
        assert!(matches!(&changes.0[&0], Edit::Existing { original, .. } if original.is_empty()));
    }
}
