use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use serde_json::Value;

#[derive(Default)]
pub struct Scripts {
    scripts: BTreeSet<PathBuf>,
}
impl Scripts {
    pub fn register(&mut self, uri: &lsp_types::Uri) -> bool {
        to_file_path(uri).is_some_and(|file| self.scripts.insert(file))
    }

    pub fn deregister(&mut self, uri: &lsp_types::Uri) -> bool {
        to_file_path(uri).is_some_and(|file| self.scripts.remove(&file))
    }

    /// rust-analyzer accepts a cargo script in `linkedProjects` only if its path ends in `.rs`.
    pub fn linked_projects(&self) -> Vec<Value> {
        self.paths(has_rs_extension)
    }

    pub fn detached_files(&self) -> Vec<Value> {
        self.paths(|path| !has_rs_extension(path))
    }

    /// rust-analyzer loads the whole directory of a cargo script as its package root, which is
    /// slow and memory-hungry for a large directory. Excluding the siblings prevents that.
    pub fn excluded_paths(&self) -> Vec<Value> {
        let script_dirs: BTreeSet<&Path> = self
            .scripts
            .iter()
            .filter_map(|path| path.parent())
            .collect();
        let mut excluded = Vec::new();
        for dir in script_dirs {
            let entries = match std::fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(e) => {
                    tracing::warn!(?dir, ?e, "failed to list siblings of scripts");
                    continue;
                }
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !self.scripts.contains(&path) {
                    excluded.push(path.to_string_lossy().into());
                }
            }
        }
        excluded
    }

    fn paths(&self, filter: impl Fn(&Path) -> bool) -> Vec<Value> {
        self.scripts
            .iter()
            .filter(|path| filter(path))
            .map(|path| path.to_string_lossy().into())
            .collect()
    }
}

fn to_file_path(uri: &lsp_types::Uri) -> Option<PathBuf> {
    url::Url::parse(uri.as_str()).ok()?.to_file_path().ok()
}

fn has_rs_extension(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "rs")
}
