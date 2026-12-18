use super::*;
use crate::site_design::tests::fixture;

fn patch() -> DesignAssignmentPatch {
    DesignAssignmentPatch {
        scope: SiteDesignScopeV1 {
            tenant_id: "t".into(),
            site_key: "shop".into(),
        },
        expected_revision: 1,
        plan_revision: 3,
        reason: "Update spacing".into(),
        design: fixture(),
        set: vec![],
        remove: vec![],
    }
}

fn pages() -> Vec<Page> {
    ["root", "branch", "child"]
        .iter()
        .enumerate()
        .map(|(i, k)| Page {
            key: k.to_string(),
            parent: [None, Some("root"), Some("branch")][i].map(String::from),
            locale: "en".into(),
            kind: AuthoredPageKindV1::Article,
        })
        .collect()
}

fn rule(target: Target) -> Assignment {
    Assignment {
        target,
        template: "default".into(),
    }
}

fn query(patch: DesignAssignmentPatch) -> DesignQuery {
    DesignQuery {
        scope: patch.scope.clone(),
        revision: 1,
        plan_revision: Some(3),
        page: None,
        preview: Some(patch),
        widths_px: vec![390, 1440],
        offset: 0,
        limit: 2,
    }
}

#[test]
fn explicit_page_then_nearest_ancestor_then_locale_then_kind() {
    let rules = [
        rule(Target::Kind {
            kind: AuthoredPageKindV1::Article,
        }),
        rule(Target::Locale {
            locale: "en".into(),
        }),
        rule(Target::Branch {
            root: "root".into(),
        }),
        rule(Target::Branch {
            root: "branch".into(),
        }),
        rule(Target::Page {
            key: "child".into(),
        }),
    ];
    let mut q = query(patch());
    q.page = Some("child".into());
    for end in 0..=rules.len() {
        let view = q
            .resolve(Some(3), Some(&fixture()), rules[..end].to_vec(), &pages())
            .unwrap();
        assert_eq!(
            view.pages[0].source.as_ref(),
            rules[..end].last().map(|a| &a.target)
        );
        assert!(view.pages[0].screens.iter().all(|s| !s.changed));
    }
}

#[test]
fn only_wide_grid_changes_and_pages_are_stable() {
    let mut edit = patch();
    edit.design.grid[1].columns = 4;
    let mut q = query(edit);
    let first = q
        .resolve(Some(3), Some(&fixture()), vec![], &pages())
        .unwrap();
    assert_eq!(first.total, 3);
    assert_eq!(first.next_offset, Some(2));
    assert!(!first.pages[0].screens[0].changed);
    assert!(first.pages[0].screens[1].changed);
    q.offset = first.next_offset.unwrap();
    let last = q
        .resolve(Some(3), Some(&fixture()), vec![], &pages())
        .unwrap();
    assert_eq!(last.pages[0].page, "child");
    assert_eq!(last.next_offset, None);
}

#[test]
fn conflicting_selectors_and_dangling_exceptions_are_rejected() {
    let mut edit = patch();
    let local = rule(Target::Page {
        key: "child".into(),
    });
    edit.set.push(local.clone());
    edit.remove.push(local.target.clone());
    assert_eq!(edit.validate("t"), Err(Failure::InvalidInput));
    edit.set.clear();
    assert!(edit
        .apply(vec![local.clone()], &pages())
        .unwrap()
        .is_empty());
    assert_eq!(edit.apply(vec![], &pages()), Err(Failure::InvalidInput));
    edit.remove.clear();
    assert_eq!(
        edit.apply(vec![local.clone()], &pages()[..2]),
        Err(Failure::InvalidInput)
    );
    let stale = Assignment {
        template: "obsolete".into(),
        ..local
    };
    assert!(matches!(
        edit.apply(vec![stale], &pages()),
        Err(Failure::Structure { .. })
    ));
}

#[test]
fn preview_requires_exact_parent_scope_and_revision() {
    let mut q = query(patch());
    assert_eq!(q.validate("another"), Err(Failure::AdmissionDenied));
    q.scope.site_key = "another".into();
    assert_eq!(q.validate("t"), Err(Failure::InvalidInput));
    let mut q = query(patch());
    q.plan_revision = Some(4);
    assert_eq!(q.validate("t"), Err(Failure::InvalidInput));
    q.plan_revision = Some(3);
    q.revision = 2;
    assert_eq!(q.validate("t"), Err(Failure::InvalidInput));
}

#[test]
fn shared_color_changes_propagate_to_components() {
    let mut edit = patch();
    edit.design.colors.get_mut("ink").unwrap().red = 40;
    let view = query(edit)
        .resolve(Some(3), Some(&fixture()), vec![], &pages())
        .unwrap();
    assert!(view
        .pages
        .iter()
        .flat_map(|p| &p.screens)
        .all(|s| s.changed));
}
