use std::fs;

use super::*;

fn candidate(row: usize, path: PathBuf, modified_date: u64, size: u64) -> Candidate {
    Candidate {
        row,
        file: DuplicateEntry {
            path,
            modified_date,
            size,
            hash: String::new(),
        },
        is_reference: false,
    }
}

fn settings(rules: &[RuleKind]) -> RuleConfig {
    RuleConfig {
        rules: rules.iter().copied().map(Rule::new).collect(),
        preferred_folders: Vec::new(),
    }
}

fn check(groups: &[Vec<Candidate>], config: &RuleConfig, mixed_types: bool, rows: usize) -> Vec<bool> {
    select_files(groups, config, mixed_types, rows, &Arc::new(AtomicBool::new(false)))
}

#[test]
fn preferred_directory_uses_path_boundaries_and_rule_priority() {
    let temp = tempfile::tempdir().unwrap();
    let preferred = temp.path().join("photos");
    let groups = [vec![
        candidate(1, preferred.join("nested/a.jpg"), 20, 42),
        candidate(2, temp.path().join("photos-other/b.jpg"), 10, 42),
    ]];
    let mut config = settings(&[RuleKind::PreferredLocation, RuleKind::FolderDepth, RuleKind::ModificationDate]);
    config.preferred_folders.push(preferred);
    assert_eq!(check(&groups, &config, false, 3), [false, false, true]);

    config.rules.swap(0, 1);
    assert_eq!(check(&groups, &config, false, 3), [false, true, false]);

    config.rules[0].enabled = false;
    assert_eq!(check(&groups, &config, false, 3), [false, false, true]);
}

#[test]
fn references_and_single_files_stay_unchecked() {
    let mut reference = candidate(1, "protected.txt".into(), 50, 100);
    reference.is_reference = true;
    let groups = [
        vec![reference, candidate(2, "ordinary.txt".into(), 10, 200)],
        vec![candidate(4, "only-file.txt".into(), 10, 200)],
    ];
    let config = settings(&[RuleKind::ModificationDate, RuleKind::FileSize]);
    assert_eq!(check(&groups, &config, false, 5), [false, false, true, false, false]);
}

#[test]
fn similar_groups_use_contents_for_exact_matches_and_resolve_ties_by_date() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a.jpg");
    let b = temp.path().join("b.jpg");
    let c = temp.path().join("c.jpg");
    fs::write(&a, "original").unwrap();
    fs::write(&b, "original").unwrap();
    fs::write(&c, "adjusted").unwrap();
    let groups = [vec![candidate(1, a, 300, 8), candidate(2, b, 200, 8), candidate(3, c, 100, 8)]];
    let mut config = settings(&[RuleKind::DuplicateType, RuleKind::ModificationDate]);
    assert_eq!(check(&groups, &config, true, 4), [false, true, false, true]);

    config.rules[0].reversed = true;
    assert_eq!(check(&groups, &config, true, 4), [false, true, true, false]);
}

#[test]
fn group_ties_have_a_stable_keeper() {
    let groups = [vec![candidate(1, "b.txt".into(), 0, u64::MAX), candidate(2, "a.txt".into(), 0, u64::MAX)]];
    let config = settings(&[RuleKind::ModificationDate, RuleKind::FileSize]);
    assert_eq!(check(&groups, &config, false, 3), [false, true, false]);
}

#[test]
fn media_index_and_storage_rules_can_prefer_either_mode() {
    let a = candidate(1, "a.jpg".into(), 20, 100);
    let b = candidate(2, "b.jpg".into(), 30, 200);
    let files = [
        FileFacts {
            candidate: &a,
            exact: None,
            preferred: false,
            indexed: Some(true),
            internal: Some(false),
            depth: 0,
        },
        FileFacts {
            candidate: &b,
            exact: None,
            preferred: false,
            indexed: Some(false),
            internal: Some(true),
            depth: 0,
        },
    ];
    let media = Rule::new(RuleKind::MediaIndex);
    let storage = Rule::new(RuleKind::StorageLocation);
    assert_eq!(choose_keeper(&files, &[media, storage]), Some(1));
    assert_eq!(choose_keeper(&files, &[storage, media]), Some(2));
    assert_eq!(choose_keeper(&files, &[Rule { reversed: true, ..media }]), Some(2));
    assert_eq!(choose_keeper(&files, &[Rule { reversed: true, ..storage }]), Some(1));
}

#[cfg(unix)]
#[test]
fn android_storage_aliases_count_from_the_volume_root() {
    let primary = Path::new("/storage/emulated/0");
    let internal = normalize_path(Path::new("/sdcard/DCIM"), Some(primary));
    assert_eq!(internal, primary.join("DCIM"));
    assert_eq!(storage_root(&internal, Some(primary)), Some((primary.into(), true)));
    assert_eq!(
        storage_root(Path::new("/storage/ABCD-1234/DCIM"), Some(primary)),
        Some((PathBuf::from("/storage/ABCD-1234"), false))
    );
}
