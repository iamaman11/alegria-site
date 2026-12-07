//! Subject-independent explicit page hierarchy.
//! A page's type or URL does not establish its parent.
use std::collections::{BTreeMap, BTreeSet};

pub struct HierarchyNode<'a> {
    pub key: &'a str,
    pub scope: &'a str,
    pub parent: &'a str,
    pub root_depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HierarchyError {
    DuplicateOrEmptyKey(String),
    MissingParent(String),
    CrossScopeParent(String),
    Cycle(String),
    DepthOverflow(String),
}

/// Calculate depth from explicit edges. A root may retain its existing
/// depth offset (e.g. a site section mounted below a locale prefix).
pub fn depths(nodes: &[HierarchyNode<'_>]) -> Result<BTreeMap<String, u32>, HierarchyError> {
    let mut index = BTreeMap::new();
    for node in nodes {
        if node.key.trim().is_empty() || index.insert(node.key, node).is_some() {
            return Err(HierarchyError::DuplicateOrEmptyKey(node.key.into()));
        }
    }

    let mut result = BTreeMap::<String, u32>::new();
    for node in nodes {
        let mut path = Vec::new();
        let mut visited = BTreeSet::new();
        let mut current = node;
        let mut depth = loop {
            if let Some(depth) = result.get(current.key) {
                break *depth;
            }
            if !visited.insert(current.key) {
                return Err(HierarchyError::Cycle(current.key.into()));
            }
            if current.parent.is_empty() {
                let depth = current.root_depth.max(1);
                result.insert(current.key.into(), depth);
                break depth;
            }
            let parent = index
                .get(current.parent)
                .ok_or_else(|| HierarchyError::MissingParent(current.key.into()))?;
            if parent.scope != current.scope {
                return Err(HierarchyError::CrossScopeParent(current.key.into()));
            }
            path.push(current.key);
            current = parent;
        };
        for key in path.into_iter().rev() {
            depth = depth
                .checked_add(1)
                .ok_or_else(|| HierarchyError::DepthOverflow(key.into()))?;
            result.insert(key.into(), depth);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node<'a>(key: &'a str, scope: &'a str, parent: &'a str) -> HierarchyNode<'a> {
        HierarchyNode {
            key,
            scope,
            parent,
            root_depth: 0,
        }
    }

    #[test]
    fn unrelated_branches_and_arbitrary_depth_are_preserved() {
        let nodes = [
            node("hardware", "shop", "warranty"),
            node("furniture", "shop", ""),
            node("warranty", "shop", "furniture"),
            node("delivery", "shop", ""),
        ];
        let result = depths(&nodes).unwrap();
        assert_eq!(result["hardware"], 3);
        assert_eq!(result["furniture"], 1);
        assert_eq!(result["delivery"], 1);
    }

    #[test]
    fn invalid_edges_never_infer_a_replacement_parent() {
        assert_eq!(
            depths(&[node("a", "site", "missing")]),
            Err(HierarchyError::MissingParent("a".into()))
        );
        assert_eq!(
            depths(&[node("a", "site", "b"), node("b", "foreign", "")]),
            Err(HierarchyError::CrossScopeParent("a".into()))
        );
        assert_eq!(
            depths(&[node("a", "site", "b"), node("b", "site", "a")]),
            Err(HierarchyError::Cycle("a".into()))
        );
        assert!(depths(&[node("a", "site", ""), node("a", "site", "")]).is_err());
    }
}
