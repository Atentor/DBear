use database::{GridBatch, GridChange, GridSaved, GridTarget, ResultSet};
use std::collections::{BTreeMap, BTreeSet};

type Row = Vec<Option<String>>;

enum Edit {
    // A new cell not in "assigned" is DEFAULT, even for a column without a default.
    Insert { assigned: BTreeSet<usize> },
    Existing { original: Row, deleted: bool },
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

    pub fn added(&self, row: usize) -> bool {
        matches!(self.0.get(&row), Some(Edit::Insert { .. }))
    }

    pub fn deleted(&self, row: usize) -> bool {
        matches!(self.0.get(&row), Some(Edit::Existing { deleted: true, .. }))
    }

    pub fn default_value(&self, row: usize, col: usize) -> bool {
        matches!(self.0.get(&row), Some(Edit::Insert {assigned}) if !assigned.contains(&col))
    }

    pub fn changed(&self, set: &ResultSet, row: usize, col: usize) -> bool {
        match self.0.get(&row) {
            Some(Edit::Insert { assigned }) => assigned.contains(&col),
            Some(Edit::Existing { original, .. }) => original[col] != set.rows[row][col],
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
        let cells = &mut set.rows[row];
        let edit = self.0.entry(row).or_insert_with(|| Edit::Existing {
            original: cells.clone(),
            deleted: false,
        });
        cells[col] = value;
        match edit {
            Edit::Insert { assigned } => {
                assigned.insert(col);
            }
            Edit::Existing {
                original,
                deleted: false,
            } if original == cells => {
                self.0.remove(&row);
            }
            _ => {}
        }
    }

    pub fn reset_cell(&mut self, set: &mut ResultSet, row: usize, col: usize) {
        match self.0.get_mut(&row) {
            Some(Edit::Insert { assigned }) => {
                assigned.remove(&col);
                set.rows[row][col] = None;
            }
            Some(Edit::Existing { original, .. }) => {
                let old = original[col].clone();
                self.put(set, row, col, old);
            }
            _ => {}
        }
    }

    pub fn toggle_delete(&mut self, set: &mut ResultSet, row: usize) {
        if self.added(row) {
            // New rows form a contiguous suffix. Removing one shifts only that suffix.
            self.0.remove(&row);
            set.rows.remove(row);
            let tail = self.0.split_off(&row);
            self.0
                .extend(tail.into_iter().map(|(r, edit)| (r - 1, edit)));
            return;
        }
        let cells = &set.rows[row];
        if let Edit::Existing { original, deleted } =
            self.0.entry(row).or_insert_with(|| Edit::Existing {
                original: cells.clone(),
                deleted: false,
            })
        {
            *deleted = !*deleted;
            if !*deleted && original == cells {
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
                Edit::Existing { original, .. } => set.rows[row] = original,
            }
        }
    }

    pub fn batch(&self, set: &ResultSet, target: &GridTarget) -> GridBatch {
        let changes = self
            .0
            .iter()
            .map(|(&r, edit)| {
                let values = || {
                    set.rows[r]
                        .iter()
                        .enumerate()
                        .filter(|(c, _)| self.changed(set, r, *c))
                        .map(|(c, v)| (c, v.clone()))
                        .collect()
                };
                match edit {
                    Edit::Insert { .. } => GridChange::Insert { values: values() },
                    Edit::Existing {
                        original,
                        deleted: false,
                    } => GridChange::Update {
                        original: original.clone(),
                        values: values(),
                    },
                    Edit::Existing {
                        original,
                        deleted: true,
                    } => GridChange::Delete {
                        original: original.clone(),
                    },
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
