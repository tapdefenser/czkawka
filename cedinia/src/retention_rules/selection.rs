use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use czkawka_core::common::model::HashType;
use czkawka_core::tools::duplicate::{DuplicateEntry, THREAD_BUFFER_SIZE, hash_calculation};
use slint::{ComponentHandle, Model, ModelRc};

use super::{Rule, RuleConfig, RuleEditor, RuleKind};
use crate::callbacks::selection_ops::{full_path_of, modified_from_entry, size_from_entry, vm_of};
use crate::callbacks::{get_model_for_tool, sync_gallery_if_similar};
use crate::model::count_checked;
use crate::{ActiveTool, AppState, FileEntry, MainWindow, RetentionRules, ScanState, flc};

#[cfg(test)]
mod tests;

pub(super) fn wire_selection(window: &MainWindow, editor: Rc<RefCell<RuleEditor>>) {
    let pending = Rc::new(RefCell::new(Arc::new(AtomicBool::new(false))));
    let cancel = Rc::clone(&pending);
    window.global::<RetentionRules>().on_cancel_selection(move || {
        cancel.borrow().store(true, Ordering::Relaxed);
    });

    let weak = window.as_weak();
    window.global::<RetentionRules>().on_select_files(move || {
        let win = weak.upgrade().expect("MainWindow dropped in retention rules on_select_files");
        let rules = win.global::<RetentionRules>();
        let state = win.global::<AppState>();
        if rules.get_busy() || state.get_delete_running() || matches!(state.get_scan_state(), ScanState::Scanning | ScanState::Stopping) {
            return;
        }
        let tool = state.get_active_tool();
        if !matches!(
            tool,
            ActiveTool::DuplicateFiles | ActiveTool::SimilarImages | ActiveTool::SameMusic | ActiveTool::SimilarVideos
        ) {
            return;
        }
        let config = editor.borrow().saved.clone();
        if !config.rules.iter().any(|rule| rule.enabled && rule.kind.available()) {
            rules.set_notice(flc!("retention_enable_rule").into());
            return;
        }
        let model = get_model_for_tool(&win, tool);
        let groups = snapshot_groups(&model);
        if groups.is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        *pending.borrow_mut() = Arc::clone(&stop);
        rules.set_busy(true);
        let weak = win.as_weak();
        let row_count = model.row_count();
        std::thread::spawn(move || {
            let checked = select_files(&groups, &config, tool != ActiveTool::DuplicateFiles, row_count, &stop);
            if let Err(error) = weak.upgrade_in_event_loop(move |win| finish_selection(&win, tool, checked, &stop)) {
                log::debug!("Cannot display retention selection: {error}");
            }
        });
    });
}

fn finish_selection(window: &MainWindow, tool: ActiveTool, checked: Vec<bool>, stop: &AtomicBool) {
    window.global::<RetentionRules>().set_busy(false);
    let state = window.global::<AppState>();
    let model = get_model_for_tool(window, tool);
    if stop.load(Ordering::Relaxed) || state.get_active_tool() != tool || model.row_count() != checked.len() {
        return;
    }
    let vm = vm_of(&model);
    vm.set_vec(
        vm.iter()
            .zip(checked)
            .map(|(mut entry, checked)| {
                entry.checked = checked;
                entry
            })
            .collect::<Vec<_>>(),
    );
    sync_gallery_if_similar(window, tool);
    state.set_selected_count(count_checked(&model));
}

struct Candidate {
    row: usize,
    file: DuplicateEntry,
    is_reference: bool,
}

fn snapshot_groups(model: &ModelRc<FileEntry>) -> Vec<Vec<Candidate>> {
    let mut groups = Vec::<Vec<Candidate>>::new();
    for (row, entry) in model.iter().enumerate() {
        if entry.is_header {
            groups.push(Vec::new());
        } else if let Some(group) = groups.last_mut() {
            group.push(Candidate {
                row,
                file: DuplicateEntry {
                    path: PathBuf::from(full_path_of(&entry)),
                    size: size_from_entry(&entry),
                    modified_date: modified_from_entry(&entry),
                    hash: String::new(),
                },
                is_reference: entry.is_reference,
            });
        }
    }
    groups
}

fn select_files(groups: &[Vec<Candidate>], config: &RuleConfig, mixed_types: bool, row_count: usize, stop: &Arc<AtomicBool>) -> Vec<bool> {
    let rules = config.rules.iter().copied().filter(|rule| rule.enabled && rule.kind.available()).collect::<Vec<_>>();
    let check_type = mixed_types && rules.iter().any(|rule| rule.kind == RuleKind::DuplicateType);
    let mut storage = StorageFacts::new(config, &rules);
    let mut hasher = ExactMatches::default();
    let mut checked = vec![false; row_count];
    for group in groups.iter().filter(|group| group.len() > 1) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if group.iter().any(|candidate| candidate.is_reference) {
            for candidate in group {
                checked[candidate.row] = !candidate.is_reference;
            }
            continue;
        }
        let exact = if check_type { hasher.identify(group, stop) } else { None };
        let files = group
            .iter()
            .enumerate()
            .map(|(index, candidate)| storage.facts(candidate, exact.as_ref().map(|exact| exact[index])))
            .collect::<Vec<_>>();
        let Some(keeper) = choose_keeper(&files, &rules) else {
            continue;
        };
        for candidate in group {
            checked[candidate.row] = candidate.row != keeper;
        }
    }
    checked
}

struct FileFacts<'a> {
    candidate: &'a Candidate,
    exact: Option<bool>,
    preferred: bool,
    indexed: Option<bool>,
    internal: Option<bool>,
    depth: u64,
}

impl FileFacts<'_> {
    fn score(&self, rule: Rule) -> Option<u64> {
        let score = match rule.kind {
            RuleKind::DuplicateType => u64::from(self.exact?),
            RuleKind::PreferredLocation => u64::from(self.preferred),
            RuleKind::MediaIndex => u64::from(self.indexed?),
            RuleKind::StorageLocation => u64::from(self.internal?),
            RuleKind::FolderDepth => u64::MAX - self.depth,
            RuleKind::ModificationDate => u64::MAX - self.candidate.file.modified_date,
            RuleKind::FileSize => self.candidate.file.size,
        };
        if rule.kind == RuleKind::ModificationDate && self.candidate.file.modified_date == 0 {
            return None;
        }
        Some(if rule.reversed { u64::MAX - score } else { score })
    }
}

fn choose_keeper(files: &[FileFacts<'_>], rules: &[Rule]) -> Option<usize> {
    let mut candidates = files.iter().collect::<Vec<_>>();
    for &rule in rules {
        if candidates.len() <= 1 {
            break;
        }
        let Some(best) = candidates.iter().try_fold(0, |best, file| Some(best.max(file.score(rule)?))) else {
            continue;
        };
        candidates.retain(|file| file.score(rule) == Some(best));
    }
    candidates
        .into_iter()
        .min_by(|a, b| a.candidate.file.path.cmp(&b.candidate.file.path))
        .map(|file| file.candidate.row)
}

struct StorageFacts {
    preferred: Vec<PathBuf>,
    indexed: Option<HashSet<PathBuf>>,
    primary: Option<PathBuf>,
    normalized_dirs: HashMap<PathBuf, PathBuf>,
}

impl StorageFacts {
    fn new(config: &RuleConfig, rules: &[Rule]) -> Self {
        #[cfg(target_os = "android")]
        let (primary, indexed) = (
            crate::file_picker_android::primary_storage_path(),
            rules
                .iter()
                .any(|rule| rule.kind == RuleKind::MediaIndex)
                .then(crate::file_picker_android::indexed_media_paths)
                .flatten(),
        );
        #[cfg(not(target_os = "android"))]
        let (primary, indexed) = (None, None);

        let preferred = if rules.iter().any(|rule| rule.kind == RuleKind::PreferredLocation) {
            config.preferred_folders.iter().map(|path| normalize_path(path, primary.as_deref())).collect()
        } else {
            Vec::new()
        };
        Self {
            preferred,
            indexed,
            primary,
            normalized_dirs: HashMap::new(),
        }
    }

    fn facts<'a>(&mut self, candidate: &'a Candidate, exact: Option<bool>) -> FileFacts<'a> {
        let path = &candidate.file.path;
        let folder = path.parent().unwrap_or_else(|| Path::new(""));
        let folder = self
            .normalized_dirs
            .entry(folder.to_owned())
            .or_insert_with(|| normalize_path(folder, self.primary.as_deref()));
        let storage = storage_root(folder, self.primary.as_deref());
        let depth_folder = storage.as_ref().and_then(|(root, _)| folder.strip_prefix(root).ok()).unwrap_or(folder);
        let depth = depth_folder.components().filter(|part| matches!(part, std::path::Component::Normal(_))).count() as u64;
        let indexed = self
            .indexed
            .as_ref()
            .map(|index| path.file_name().is_some_and(|name| index.contains(&folder.join(name))) || index.contains(path));
        FileFacts {
            candidate,
            exact,
            preferred: self.preferred.iter().any(|preferred| folder.starts_with(preferred)),
            indexed,
            internal: storage.map(|(_, internal)| internal),
            depth,
        }
    }
}

fn normalize_path(path: &Path, primary: Option<&Path>) -> PathBuf {
    if let Some(primary) = primary {
        for alias in ["/sdcard", "/mnt/sdcard", "/storage/self/primary"] {
            if let Ok(suffix) = path.strip_prefix(alias) {
                return primary.join(suffix);
            }
        }
    }
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

fn storage_root(folder: &Path, primary: Option<&Path>) -> Option<(PathBuf, bool)> {
    let primary = primary?;
    if folder.starts_with(primary) {
        return Some((primary.to_owned(), true));
    }
    for external in ["/storage", "/mnt/media_rw"] {
        if let Ok(relative) = folder.strip_prefix(external)
            && let Some(volume) = relative.iter().next()
            && volume != "emulated"
            && volume != "self"
        {
            return Some((Path::new(external).join(volume), false));
        }
    }
    ["/mnt/extSdCard", "/mnt/external_sd"]
        .into_iter()
        .find(|root| folder.starts_with(root))
        .map(|root| (PathBuf::from(root), false))
}

#[derive(Default)]
struct ExactMatches {
    buffer: Vec<u8>,
    bytes_read: Arc<AtomicU64>,
}

impl ExactMatches {
    fn identify(&mut self, files: &[Candidate], stop: &Arc<AtomicBool>) -> Option<Vec<bool>> {
        let mut size_counts = HashMap::<u64, usize>::new();
        for candidate in files {
            *size_counts.entry(candidate.file.size).or_default() += 1;
        }
        let mut hashes = Vec::with_capacity(files.len());
        let mut hash_counts = HashMap::<(u64, String), usize>::new();
        for candidate in files {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let file = &candidate.file;
            let hash = if size_counts.get(&file.size) == Some(&1) {
                None
            } else {
                self.buffer.resize(THREAD_BUFFER_SIZE, 0);
                let hash = hash_calculation(&mut self.buffer, file, HashType::Blake3, &self.bytes_read, stop)
                    .map_err(|error| log::warn!("Retention rule could not verify {}: {error}", file.path.display()))
                    .ok()??;
                let key = (file.size, hash);
                *hash_counts.entry(key.clone()).or_default() += 1;
                Some(key)
            };
            hashes.push(hash);
        }
        Some(
            hashes
                .iter()
                .map(|hash| hash.as_ref().and_then(|key| hash_counts.get(key)).is_some_and(|count| *count > 1))
                .collect(),
        )
    }
}
