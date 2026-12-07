use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Rule, RuleConfig, RuleEditor, RuleKind};
use crate::{MainWindow, RetentionRuleEdit, RetentionRuleRow, RetentionRules, flc};

pub(super) fn wire_editor(window: &MainWindow, editor: &Rc<RefCell<RuleEditor>>) {
    let weak = window.as_weak();
    let editor_state = Rc::clone(editor);
    window.global::<RetentionRules>().on_open(move || {
        let win = weak.upgrade().expect("MainWindow dropped in retention rules on_open");
        let rules = win.global::<RetentionRules>();
        if rules.get_visible() || rules.get_busy() {
            return;
        }
        let mut editor = editor_state.borrow_mut();
        refresh_editor(&rules, &editor.saved);
        editor.draft = Some(editor.saved.clone());
        rules.set_error(SharedString::default());
        rules.set_notice(SharedString::default());
        rules.set_visible(true);
    });

    wire_draft_edits(window, editor);
    wire_folder_picker(window);

    let weak = window.as_weak();
    let editor = Rc::clone(editor);
    window.global::<RetentionRules>().on_close(move |discard| {
        let win = weak.upgrade().expect("MainWindow dropped in retention rules on_close");
        let rules = win.global::<RetentionRules>();
        let mut editor = editor.borrow_mut();
        let Some(draft) = editor.draft.take() else {
            return;
        };
        if !discard && draft != editor.saved {
            if let Err(error) = draft.save() {
                log::error!("Cannot save retention rules at {:?}: {error}", super::config_path());
                rules.set_error(flc!("retention_save_failed").into());
                editor.draft = Some(draft);
                return;
            }
            editor.saved = draft;
            rules.set_notice(flc!("retention_saved").into());
        }
        rules.set_visible(false);
    });
}

fn wire_draft_edits(window: &MainWindow, editor: &Rc<RefCell<RuleEditor>>) {
    let weak = window.as_weak();
    let editor_state = Rc::clone(editor);
    window.global::<RetentionRules>().on_edit_rule(move |index, action, target| {
        let win = weak.upgrade().expect("MainWindow dropped in retention rules on_edit_rule");
        let mut editor = editor_state.borrow_mut();
        let Some(draft) = &mut editor.draft else {
            return;
        };
        let index = index as usize;
        match action {
            RetentionRuleEdit::Toggle => draft.rules[index].enabled = !draft.rules[index].enabled,
            RetentionRuleEdit::SwitchMode => draft.rules[index].reversed = !draft.rules[index].reversed,
            RetentionRuleEdit::Move => {
                let rule = draft.rules.remove(index);
                draft.rules.insert(target as usize, rule);
            }
        }
        refresh_editor(&win.global::<RetentionRules>(), draft);
    });

    let weak = window.as_weak();
    let editor_state = Rc::clone(editor);
    window.global::<RetentionRules>().on_add_folder(move |path| {
        let win = weak.upgrade().expect("MainWindow dropped in retention rules on_add_folder");
        let mut editor = editor_state.borrow_mut();
        let Some(draft) = &mut editor.draft else {
            return;
        };
        let rules = win.global::<RetentionRules>();
        let path = PathBuf::from(path.as_str());
        if !path.is_absolute() || !path.is_dir() {
            rules.set_error(flc!("retention_invalid_folder").into());
        } else {
            rules.set_error(SharedString::default());
            if !draft.preferred_folders.contains(&path) {
                draft.preferred_folders.push(path);
                refresh_editor(&rules, draft);
            }
        }
    });

    let weak = window.as_weak();
    let editor = Rc::clone(editor);
    window.global::<RetentionRules>().on_remove_folder(move |index| {
        let win = weak.upgrade().expect("MainWindow dropped in retention rules on_remove_folder");
        if let Some(draft) = &mut editor.borrow_mut().draft {
            draft.preferred_folders.remove(index as usize);
            refresh_editor(&win.global::<RetentionRules>(), draft);
        }
    });
}

fn wire_folder_picker(window: &MainWindow) {
    #[cfg(target_os = "android")]
    window.global::<RetentionRules>().on_pick_folder(crate::file_picker_android::pick_preferred_directory);

    #[cfg(not(target_os = "android"))]
    {
        let weak = window.as_weak();
        window.global::<RetentionRules>().on_pick_folder(move || {
            let win = weak.upgrade().expect("MainWindow dropped in retention rules on_pick_folder");
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                win.global::<RetentionRules>().invoke_add_folder(path.to_string_lossy().as_ref().into());
            }
        });
    }
}

fn refresh_editor(ui: &RetentionRules, config: &RuleConfig) {
    let rows = config.rules.iter().map(|rule| rule_row(*rule, config.preferred_folders.len())).collect::<Vec<_>>();
    ui.set_rows(ModelRc::new(VecModel::from(rows)));
    let folders = config
        .preferred_folders
        .iter()
        .map(|path| SharedString::from(path.to_string_lossy().as_ref()))
        .collect::<Vec<_>>();
    ui.set_folders(ModelRc::new(VecModel::from(folders)));
}

fn rule_row(rule: Rule, folder_count: usize) -> RetentionRuleRow {
    let title = match rule.kind {
        RuleKind::DuplicateType => flc!("retention_duplicate_type"),
        RuleKind::PreferredLocation => flc!("retention_preferred_location"),
        RuleKind::MediaIndex => flc!("retention_media_index"),
        RuleKind::StorageLocation => flc!("retention_storage_location"),
        RuleKind::FolderDepth => flc!("retention_folder_depth"),
        RuleKind::ModificationDate => flc!("retention_modification_date"),
        RuleKind::FileSize => flc!("retention_file_size"),
    };
    let mode = if rule.kind.available() {
        match (rule.kind, rule.reversed) {
            (RuleKind::DuplicateType, false) => flc!("retention_exact"),
            (RuleKind::DuplicateType, true) => flc!("retention_similar"),
            (RuleKind::PreferredLocation, _) => flc!("retention_folder_count", count = folder_count),
            (RuleKind::MediaIndex, false) => flc!("retention_indexed"),
            (RuleKind::MediaIndex, true) => flc!("retention_unindexed"),
            (RuleKind::StorageLocation, false) => flc!("retention_internal"),
            (RuleKind::StorageLocation, true) => flc!("retention_external"),
            (RuleKind::FolderDepth, false) => flc!("retention_shallow"),
            (RuleKind::FolderDepth, true) => flc!("retention_deep"),
            (RuleKind::ModificationDate, false) => flc!("retention_older"),
            (RuleKind::ModificationDate, true) => flc!("retention_newer"),
            (RuleKind::FileSize, false) => flc!("retention_larger"),
            (RuleKind::FileSize, true) => flc!("retention_smaller"),
        }
    } else {
        flc!("retention_android_only")
    };
    RetentionRuleRow {
        title: title.into(),
        mode: mode.into(),
        enabled: rule.enabled,
        available: rule.kind.available(),
        is_location_rule: rule.kind == RuleKind::PreferredLocation,
    }
}
