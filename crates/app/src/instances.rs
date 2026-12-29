//! A window owns a snapshot until the OS releases its lock, even after a crash.
use super::{Snapshot, Workspace, WorkspaceFile};
use std::{
    fs::{self, File},
    io,
    path::Path,
};

fn lock(file: &WorkspaceFile) -> io::Result<Option<File>> {
    // Atomic replacement changes the data file. Never replace the lock file.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(file.path().with_extension("lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

pub(super) fn open(file: WorkspaceFile) -> io::Result<(WorkspaceFile, File, Option<Snapshot>)> {
    let path = file.path();
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Caminho inválido"))?;
    fs::create_dir_all(dir)?;
    let Some(lease) = lock(&file)? else {
        for index in 1..=u32::MAX {
            let slot = WorkspaceFile::at(path.with_extension(format!("{index}.dat")));
            if let Some(lease) = lock(&slot)? {
                let saved = Workspace::read(&slot)?;
                return Ok((slot, lease, saved));
            }
        }
        return Err(io::Error::other(
            "Não foi possível reservar uma área de trabalho.",
        ));
    };
    let mut saved = Workspace::read(&file)?;
    let mut others = Vec::new();
    for entry in fs::read_dir(dir)? {
        let candidate = entry?.path();
        let Some(index) = candidate
            .file_stem()
            .and_then(|stem| Path::new(stem).extension())
            .and_then(|ext| ext.to_str())
            .and_then(|ext| ext.parse::<u32>().ok())
        else {
            continue;
        };
        if index == 0 || candidate != path.with_extension(format!("{index}.dat")) {
            continue;
        }
        let extra = WorkspaceFile::at(candidate);
        if let Some(lease) = lock(&extra)?
            && let Some(other) = Workspace::read(&extra)?
        {
            if let Some(main) = &mut saved {
                main.merge(other);
            } else {
                saved = Some(other);
            }
            others.push((extra, lease));
        }
    }
    // Keep every source reserved and intact until the combined file is durable.
    if !others.is_empty()
        && let Some(snapshot) = &saved
    {
        snapshot.write(&file)?;
        for (extra, _lease) in others {
            fs::remove_file(extra.path())?;
        }
    }
    Ok((file, lease, saved))
}

impl Snapshot {
    fn merge(&mut self, other: Self) {
        let profiles: Vec<_> = other
            .profiles
            .into_iter()
            .map(|profile| {
                if let Some(index) = self
                    .profiles
                    .iter()
                    .position(|p| p.target == profile.target && p.context == profile.context)
                {
                    for saved in profile.breakpoints {
                        saved.merge_into(&mut self.profiles[index].breakpoints);
                    }
                    index
                } else {
                    self.profiles.push(profile);
                    self.profiles.len() - 1
                }
            })
            .collect();
        for mut tab in other.tabs {
            tab.profile = tab.profile.and_then(|i| profiles.get(i).copied());
            // Retrying after a crash between write and removal is idempotent.
            if !self.tabs.contains(&tab) {
                self.tabs.push(tab);
            }
        }
        self.next_sql = self.next_sql.max(other.next_sql);
    }
}
