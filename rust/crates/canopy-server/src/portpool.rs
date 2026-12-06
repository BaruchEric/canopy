//! The shared preview-port pool used by kept trees and task sessions.
//!
//! Bun's `BranchTrees` owns one synchronous map for both consumers.  Keeping
//! that map in an `Arc` lets the native tree routes and the task supervisor
//! serialize seed/hold/release without opening a second allocation domain.

use canopy_core::branchtrees::{TREE_PORTS_DEFAULT, TREES_RECORD, parse_trees_record};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

#[derive(Debug)]
pub struct PortPool {
    ports: Vec<u16>,
    held: Mutex<HashMap<String, Vec<u16>>>,
}

impl PortPool {
    pub fn from_env() -> Self {
        let spec = std::env::var("CANOPY_TREE_PORTS").unwrap_or_else(|_| TREE_PORTS_DEFAULT.into());
        Self::new(parse_range(&spec))
    }

    pub fn new(ports: Vec<u16>) -> Self {
        Self {
            ports,
            held: Mutex::new(HashMap::new()),
        }
    }

    pub fn ports(&self) -> &[u16] {
        &self.ports
    }

    /// Reserve ports in the pool's FNV order, skipping `taken` listeners.
    /// An owner holding the requested number keeps its existing allocation.
    pub fn hold_with_taken(
        &self,
        owner: &str,
        key: &str,
        count: usize,
        taken: &HashSet<u16>,
    ) -> Option<Vec<u16>> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = held.get(owner).filter(|ports| ports.len() == count) {
            return Some(existing.clone());
        }
        held.remove(owner);
        let busy = held
            .values()
            .flatten()
            .copied()
            .chain(taken.iter().copied())
            .collect();
        let ports = canopy_core::branchtrees::tree_ports_for(key, count, &self.ports, &busy)?;
        held.insert(owner.to_owned(), ports.clone());
        Some(ports)
    }

    #[cfg(test)]
    pub fn hold(&self, owner: &str, key: &str, count: usize) -> Option<Vec<u16>> {
        self.hold_with_taken(owner, key, count, &HashSet::new())
    }

    pub fn seed(&self, owner: &str, ports: &[u16]) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        held.insert(owner.to_string(), ports.to_vec());
    }

    pub fn release(&self, owner: &str) {
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(owner);
    }

    pub(crate) fn tree_owner(dir: &str) -> String {
        format!("tree:{dir}")
    }

    pub(crate) fn kept_port(&self, dir: &str) -> Option<u16> {
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&Self::tree_owner(dir))
            .and_then(|ports| ports.first().copied())
    }

    /// Seed all kept-tree ports before either task or tree allocation starts.
    /// Invalid records are ignored just as the Bun parser ignores them.
    pub fn seed_tree_records(&self, config_dir: &str) {
        let root = std::path::Path::new(config_dir).join("trees");
        let Ok(repos) = std::fs::read_dir(root) else {
            return;
        };
        for repo in repos.flatten() {
            let path = repo.path().join(TREES_RECORD);
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            let Ok(rows) = parse_trees_record(&text) else {
                continue;
            };
            for row in rows {
                let slug = row.slug.as_str();
                if std::path::Path::new(slug)
                    .file_name()
                    .and_then(|name| name.to_str())
                    != Some(slug)
                {
                    continue;
                }
                let Some(port) = row.json["port"].as_u64() else {
                    continue;
                };
                if port == 0 || port > u64::from(u16::MAX) {
                    continue;
                }
                self.seed(
                    &Self::tree_owner(&repo.path().join(slug).to_string_lossy()),
                    &[port as u16],
                );
            }
        }
    }
}

pub fn parse_range(spec: &str) -> Vec<u16> {
    canopy_core::preview::parse_port_range(Some(spec))
}

impl Default for PortPool {
    fn default() -> Self {
        Self::from_env()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ranges_like_branch_trees() {
        assert_eq!(
            parse_range("7900-7902, 7902, 7910"),
            vec![7900, 7901, 7902, 7910]
        );
        assert!(parse_range("0,off,").is_empty());
        assert_eq!(parse_range("3-1"), vec![1, 2, 3]);
    }

    #[test]
    fn seeded_tree_ports_and_task_reservations_have_separate_owners() {
        let scratch = tempfile::tempdir().unwrap();
        let repo = scratch.path().join("trees/app");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join(TREES_RECORD), r#"{"trees":[{"slug":"feature","branch":"feature","port":7901},{"slug":"bad","port":7903}]}"#).unwrap();
        let tree = repo.join("feature");
        let dir = tree.to_str().unwrap();
        let pool = PortPool::new(vec![7901, 7902, 7903]);
        pool.seed_tree_records(scratch.path().to_str().unwrap());
        assert_eq!(pool.kept_port(dir), Some(7901));
        assert_eq!(
            pool.hold_with_taken("task", "dev", 1, &HashSet::from([7902])),
            Some(vec![7903])
        );
        pool.seed("task", &[7901, 7903]);
        pool.release(&PortPool::tree_owner(dir));
        assert_eq!(pool.kept_port(dir), None);
        assert_eq!(pool.hold("other", "other", 2), None);
        pool.release("task");
        assert!(pool.hold("other", "other", 3).is_some());
    }

    #[test]
    fn holds_are_shared_and_released() {
        let pool = PortPool::new(vec![7900, 7901]);
        assert_eq!(pool.hold("tree", "branch", 1).unwrap().len(), 1);
        assert!(pool.hold("task", "other", 2).is_none());
        pool.release("tree");
        assert_eq!(pool.hold("task", "other", 2), Some(vec![7901, 7900]));
        pool.release("task");
        assert!(pool.hold("next", "next", 2).is_some());
    }
}
