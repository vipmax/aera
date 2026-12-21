use super::turn_diff::GitTurnState;
use super::*;

#[test]
fn parses_unified_diff_into_multibuffer_and_files() {
    let diff = b"\
diff --git a/src/lib.rs b/src/lib.rs
index 1234567..89abcdef 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,4 @@
 fn hello() {
-    println!(\"old\");
+    println!(\"new\");
+    println!(\"extra\");
 }
";
    let (mb, files) = parse_diff_bytes(diff, &HashSet::new(), false);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path.as_ref(), "src/lib.rs");
    assert_eq!(files[0].additions, 2);
    assert_eq!(files[0].deletions, 1);
    assert_eq!(mb.excerpts.len(), 1);
    assert_eq!(mb.total_lines(), 5);
    let hunk = mb.excerpts[0].hunk.as_ref().expect("hunk exists");
    assert_eq!(hunk.old_range, 1..4);
    assert_eq!(hunk.new_range, 1..5);
    let buf = mb.buffer(mb.excerpts[0].buffer_id).expect("buf exists");
    assert!(!buf.is_full_file);
}

#[test]
fn parses_single_line_replacement_with_word_diff() {
    let diff = b"\
diff --git a/src/lib.rs b/src/lib.rs
index 1234567..89abcdef 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,3 @@
 fn hello() {
-    let count = 1;
+    let total = 1;
 }
";
    let (mb, _) = parse_diff_bytes(diff, &HashSet::new(), false);
    let hunk = mb.excerpts[0].hunk.as_ref().expect("hunk exists");
    let del = hunk.line(1).expect("del line");
    let add = hunk.line(2).expect("add line");
    assert_eq!(del.word_diff_ranges.len(), 1);
    assert_eq!(add.word_diff_ranges.len(), 1);
    assert_eq!(&del.text[del.word_diff_ranges[0].clone()], "count");
    assert_eq!(&add.text[add.word_diff_ranges[0].clone()], "total");
}

#[test]
fn parses_diff_paths_with_spaces() {
    let diff = b"\
diff --git a/docs/my notes b/draft.txt b/docs/my notes b/draft.txt
index 1234567..89abcdef 100644
--- a/docs/my notes b/draft.txt
+++ b/docs/my notes b/draft.txt
@@ -1,1 +1,2 @@
 hello
+world
";
    let (mb, files) = parse_diff_bytes(diff, &HashSet::new(), false);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path.as_ref(), "docs/my notes b/draft.txt");
    assert_eq!(
        mb.excerpts[0].file_path.as_ref(),
        "docs/my notes b/draft.txt"
    );
}

#[test]
fn parses_hunk_lines_starting_with_triple_plus_or_minus() {
    let diff = b"\
diff --git a/README.md b/README.md
index 1234567..89abcdef 100644
--- a/README.md
+++ b/README.md
@@ -1,2 +1,2 @@
--- old heading
+++ b/nested/diff
 context
";
    let (mb, files) = parse_diff_bytes(diff, &HashSet::new(), false);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].additions, 1);
    assert_eq!(files[0].deletions, 1);
    let hunk = mb.excerpts[0].hunk.as_ref().expect("hunk exists");
    assert_eq!(hunk.line_count(), 3);
    assert_eq!(hunk.line(0).expect("l0").kind, DiffLineKind::Deleted);
    assert_eq!(hunk.line(0).expect("l0").text, "-- old heading");
    assert_eq!(hunk.line(1).expect("l1").kind, DiffLineKind::Added);
    assert_eq!(hunk.line(1).expect("l1").text, "++ b/nested/diff");
}

#[test]
fn turn_summary_tracks_modified_created_deleted_and_undo_redo() {
    use aera_agent_chat::TurnDiffBackend as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-turn-diff-undo-redo-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("sub")).expect("mkdir sub");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    std::fs::write(repo.join("tracked.txt"), "line1\nline2\n").expect("write");
    std::fs::write(repo.join("sub/del.txt"), "bye\n").expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    std::fs::write(repo.join("tracked.txt"), "line1\npre-turn-dirty\n").expect("write dirty");
    std::fs::write(repo.join("pre_untracked.txt"), "before\n").expect("write untracked");

    let backend = GitTurnDiffBackend;
    let snapshot = backend.capture_snapshot(&repo).expect("git snapshot");

    std::fs::write(
        repo.join("tracked.txt"),
        "line1\npre-turn-dirty\nturn-added\n",
    )
    .expect("modify tracked");
    std::fs::write(repo.join("pre_untracked.txt"), "before\nafter\n").expect("modify untracked");
    std::fs::create_dir_all(repo.join("nested/dir")).expect("mkdir nested");
    std::fs::write(repo.join("nested/dir/created.rs"), "fn main() {}\n").expect("create file");
    std::fs::remove_file(repo.join("sub/del.txt")).expect("delete tracked");

    let mut summary = backend.compute_summary(&repo, &snapshot).expect("summary");
    let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"tracked.txt"));
    assert!(paths.contains(&"pre_untracked.txt"));
    assert!(paths.contains(&"nested/dir/created.rs"));
    assert!(paths.contains(&"sub/del.txt"));

    let raw_diff = summary.raw_diff.as_deref().expect("raw_diff");
    let (mb, files) = parse_diff_bytes(raw_diff.as_bytes(), &HashSet::new(), false);
    assert_eq!(files.len(), 4);
    assert!(!mb.excerpts.is_empty());

    assert!(backend.revert_turn(Some(&repo), &mut summary));
    assert!(summary.is_reverted);
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
        "line1\npre-turn-dirty\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("pre_untracked.txt")).expect("read"),
        "before\n"
    );
    assert!(!repo.join("nested/dir/created.rs").exists());
    assert!(!repo.join("nested").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("sub/del.txt")).expect("read"),
        "bye\n"
    );

    assert!(backend.restore_turn(Some(&repo), &mut summary));
    assert!(!summary.is_reverted);
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
        "line1\npre-turn-dirty\nturn-added\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("pre_untracked.txt")).expect("read"),
        "before\nafter\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("nested/dir/created.rs")).expect("read"),
        "fn main() {}\n"
    );
    assert!(!repo.join("sub/del.txt").exists());

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn turn_summary_preserves_index_handles_staged_untracked_rename_and_raw_diff_fallback() {
    use aera_agent_chat::TurnDiffBackend as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-turn-diff-edge-cases-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("mkdir");
    let run = |args: &[&str]| -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    run(&["init"]);
    std::fs::write(repo.join("tracked.txt"), "base\n").expect("write");
    std::fs::write(repo.join("rename_old.txt"), "rename body\n").expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    // Pre-turn: tracked.txt has unstaged edits, and staged_untracked.txt is untracked.
    std::fs::write(repo.join("tracked.txt"), "base\npre-turn-unstaged\n").expect("dirty");
    std::fs::write(repo.join("staged_untracked.txt"), "pre-untracked\n").expect("untracked");

    let backend = GitTurnDiffBackend;
    let snapshot = backend.capture_snapshot(&repo).expect("snapshot");

    // Turn:
    // 1. Modifies dirty tracked.txt (unstaged).
    // 2. Modifies staged_untracked.txt AND stages it (`git add`).
    // 3. Creates created_staged.txt AND stages it (`git add`).
    // 4. Renames rename_old.txt -> rename_new.txt via `git mv`.
    std::fs::write(
        repo.join("tracked.txt"),
        "base\npre-turn-unstaged\nturn-edit\n",
    )
    .expect("modify tracked");
    std::fs::write(
        repo.join("staged_untracked.txt"),
        "pre-untracked\nturn-untracked-edit\n",
    )
    .expect("modify untracked");
    std::fs::write(repo.join("created_staged.txt"), "brand new\n").expect("create");
    run(&["add", "staged_untracked.txt", "created_staged.txt"]);
    run(&["mv", "rename_old.txt", "rename_new.txt"]);

    let mut summary = backend.compute_summary(&repo, &snapshot).expect("summary");
    let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"tracked.txt"));
    assert!(paths.contains(&"staged_untracked.txt"));
    assert!(paths.contains(&"created_staged.txt"));
    assert!(paths.contains(&"rename_old.txt"));
    assert!(paths.contains(&"rename_new.txt"));

    // Ensure staged_untracked.txt diff only contains the turn line, not pre-turn content.
    let raw_diff = summary.raw_diff.as_deref().expect("raw_diff");
    assert!(raw_diff.contains("+turn-untracked-edit"));
    assert!(!raw_diff.contains("+pre-untracked"));

    // Undo must restore all files on disk AND keep pre-turn index state (nothing newly staged).
    assert!(backend.revert_turn(Some(&repo), &mut summary));
    assert!(summary.is_reverted);
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
        "base\npre-turn-unstaged\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("staged_untracked.txt")).expect("read"),
        "pre-untracked\n"
    );
    assert!(!repo.join("created_staged.txt").exists());
    assert!(!repo.join("rename_new.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("rename_old.txt")).expect("read"),
        "rename body\n"
    );
    assert_eq!(run(&["diff", "--cached", "--name-only"]).trim(), "");

    // Redo restores turn changes and preserves unstaged status for tracked.txt.
    assert!(backend.restore_turn(Some(&repo), &mut summary));
    assert!(!summary.is_reverted);
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
        "base\npre-turn-unstaged\nturn-edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("staged_untracked.txt")).expect("read"),
        "pre-untracked\nturn-untracked-edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("created_staged.txt")).expect("read"),
        "brand new\n"
    );
    assert!(!repo.join("rename_old.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("rename_new.txt")).expect("read"),
        "rename body\n"
    );
    let staged_after_redo = run(&["diff", "--cached", "--name-only"]);
    assert!(!staged_after_redo.contains("tracked.txt"));

    // Undo again, then simulate pruned post_turn_commit_hash -> must fall back to raw_diff.
    assert!(backend.revert_turn(Some(&repo), &mut summary));
    let mut state = GitTurnState::from_summary(&summary);
    state.post_turn_commit_hash = Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
    state.save_into(&mut summary);
    assert!(backend.restore_turn(Some(&repo), &mut summary));
    assert!(!summary.is_reverted);
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
        "base\npre-turn-unstaged\nturn-edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("created_staged.txt")).expect("read"),
        "brand new\n"
    );

    // If neither post_turn_commit_hash nor raw_diff is usable, restore_turn must fail cleanly.
    assert!(backend.revert_turn(Some(&repo), &mut summary));
    let mut broken = summary.clone();
    let mut broken_state = GitTurnState::from_summary(&broken);
    broken_state.post_turn_commit_hash =
        Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
    broken_state.save_into(&mut broken);
    broken.raw_diff = None;
    assert!(!backend.restore_turn(Some(&repo), &mut broken));
    assert!(broken.is_reverted);

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn checkpoint_restores_full_working_tree_index_untracked_and_undo_restore() {
    use aera_agent_chat::TurnDiffBackend as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-checkpoint-restore-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("mkdir");
    let run = |args: &[&str]| -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    run(&["init"]);
    std::fs::write(repo.join("committed.txt"), "v1\n").expect("write");
    std::fs::write(repo.join("staged_file.txt"), "s1\n").expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    // Pre-checkpoint state:
    // - committed.txt has unstaged edit
    // - staged_file.txt has staged edit
    // - note.txt is untracked
    std::fs::write(repo.join("committed.txt"), "v1\ndirty-at-cp\n").expect("dirty");
    std::fs::write(repo.join("staged_file.txt"), "s1\nstaged-at-cp\n").expect("staged");
    run(&["add", "staged_file.txt"]);
    std::fs::write(repo.join("note.txt"), "untracked-at-cp\n").expect("untracked");

    let backend = GitTurnDiffBackend;
    let cp_snap = backend.capture_snapshot(&repo).expect("cp snapshot");
    let cp_json = backend
        .snapshot_to_checkpoint(&cp_snap)
        .expect("serialize cp");

    // Later turns + manual terminal edits mutate everything:
    std::fs::write(repo.join("committed.txt"), "v1\nlater-change\n").expect("modify");
    std::fs::write(repo.join("staged_file.txt"), "completely-overwritten\n").expect("modify");
    run(&["add", "committed.txt"]);
    std::fs::remove_file(repo.join("note.txt")).expect("delete untracked");
    std::fs::create_dir_all(repo.join("extra/sub")).expect("mkdir");
    std::fs::write(repo.join("extra/sub/temp.rs"), "pub fn tmp() {}\n").expect("create");

    // Capture pre-restore snapshot (for Undo Restore), then restore checkpoint.
    let pre_restore_snap = backend.capture_snapshot(&repo).expect("pre-restore");
    let pre_restore_json = backend
        .snapshot_to_checkpoint(&pre_restore_snap)
        .expect("pre-restore json");

    assert!(backend.restore_checkpoint(&repo, &cp_json));
    assert_eq!(
        std::fs::read_to_string(repo.join("committed.txt")).expect("read"),
        "v1\ndirty-at-cp\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("staged_file.txt")).expect("read"),
        "s1\nstaged-at-cp\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("note.txt")).expect("read"),
        "untracked-at-cp\n"
    );
    assert!(!repo.join("extra/sub/temp.rs").exists());
    assert!(!repo.join("extra").exists());
    // Exact staging area must also match checkpoint (staged_file.txt staged, committed.txt unstaged).
    assert_eq!(
        run(&["diff", "--cached", "--name-only"]).trim(),
        "staged_file.txt"
    );

    // Undo Restore must bring back the post-turn state cleanly.
    assert!(backend.restore_checkpoint(&repo, &pre_restore_json));
    assert_eq!(
        std::fs::read_to_string(repo.join("committed.txt")).expect("read"),
        "v1\nlater-change\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("staged_file.txt")).expect("read"),
        "completely-overwritten\n"
    );
    assert!(!repo.join("note.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("extra/sub/temp.rs")).expect("read"),
        "pub fn tmp() {}\n"
    );
    assert_eq!(
        run(&["diff", "--cached", "--name-only"]).trim(),
        "committed.txt
staged_file.txt"
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn turn_diff_and_checkpoint_work_when_working_dir_is_repo_subdirectory() {
    use aera_agent_chat::TurnDiffBackend as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-subdir-turn-diff-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    let subdir = repo.join("packages/app");
    std::fs::create_dir_all(&subdir).expect("mkdir subdir");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    std::fs::write(subdir.join("main.rs"), "fn a() {}\n").expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    let backend = GitTurnDiffBackend;
    let snapshot = backend.capture_snapshot(&subdir).expect("snapshot");
    let cp = backend.snapshot_to_checkpoint(&snapshot).expect("cp");

    std::fs::write(subdir.join("main.rs"), "fn a() {}\nfn b() {}\n").expect("modify");
    std::fs::write(subdir.join("extra.rs"), "pub fn x() {}\n").expect("create");

    let mut summary = backend
        .compute_summary(&subdir, &snapshot)
        .expect("summary");
    let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"packages/app/main.rs"));
    assert!(paths.contains(&"packages/app/extra.rs"));

    assert!(backend.revert_turn(Some(&subdir), &mut summary));
    assert!(summary.is_reverted);
    assert_eq!(
        std::fs::read_to_string(subdir.join("main.rs")).expect("read main.rs"),
        "fn a() {}\n"
    );
    assert!(!subdir.join("extra.rs").exists());

    assert!(backend.restore_turn(Some(&subdir), &mut summary));
    assert!(!summary.is_reverted);
    assert_eq!(
        std::fs::read_to_string(subdir.join("main.rs")).expect("read main.rs"),
        "fn a() {}\nfn b() {}\n"
    );
    assert!(subdir.join("extra.rs").exists());

    assert!(backend.restore_checkpoint(&subdir, &cp));
    assert_eq!(
        std::fs::read_to_string(subdir.join("main.rs")).expect("read main.rs"),
        "fn a() {}\n"
    );
    assert!(!subdir.join("extra.rs").exists());

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn revert_aborts_atomically_on_missing_base_ref_and_restore_handles_binary_with_pruned_post_hash() {
    use aera_agent_chat::TurnDiffBackend as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-atomic-binary-turn-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("mkdir");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    std::fs::write(repo.join("tracked.txt"), "hello\n").expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    let backend = GitTurnDiffBackend;
    let snapshot = backend.capture_snapshot(&repo).expect("snapshot");

    std::fs::write(repo.join("tracked.txt"), "hello\nworld\n").expect("modify");
    let bin_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x00, 0x01, 0x02, 0xff];
    std::fs::write(repo.join("image.bin"), bin_bytes).expect("write binary");

    let mut summary = backend.compute_summary(&repo, &snapshot).expect("summary");

    // Corrupt base_commit_hash before revert: must fail cleanly without deleting image.bin.
    let mut broken = summary.clone();
    let mut broken_state = GitTurnState::from_summary(&broken);
    broken_state.base_commit_hash = Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
    broken_state.save_into(&mut broken);
    assert!(!backend.revert_turn(Some(&repo), &mut broken));
    assert!(!broken.is_reverted);
    assert!(repo.join("image.bin").exists());

    // Normal revert, then simulate pruned post_turn_commit_hash -> restore must recover both
    // tracked.txt (via raw_diff section) and binary image.bin (via saved_created_files).
    assert!(backend.revert_turn(Some(&repo), &mut summary));
    assert!(!repo.join("image.bin").exists());
    let mut state = GitTurnState::from_summary(&summary);
    state.post_turn_commit_hash = Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
    state.save_into(&mut summary);
    assert!(backend.restore_turn(Some(&repo), &mut summary));
    assert!(!summary.is_reverted);
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).expect("read tracked.txt"),
        "hello\nworld\n"
    );
    assert_eq!(
        std::fs::read(repo.join("image.bin")).expect("read image.bin"),
        bin_bytes
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn load_repo_snapshot_and_file_diff_handle_untracked_text_spaces_empty_and_binary() {
    let repo = std::env::temp_dir().join(format!(
        "aera-untracked-diff-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("docs")).expect("mkdir");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    std::fs::write(repo.join("README.md"), "init\n").expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    std::fs::write(repo.join("docs/my notes.txt"), "line1\nline2").expect("write text");
    std::fs::write(repo.join(" leading-space.txt"), "padded\n").expect("write leading space");
    std::fs::write(repo.join("empty.txt"), "").expect("write empty");
    std::fs::write(repo.join("blob.bin"), [0x89, b'P', b'N', b'G', 0x00, 0xff])
        .expect("write binary");

    let snap = load_repo_snapshot(&repo);
    assert_eq!(snap.files.len(), 4);

    let notes = snap
        .files
        .iter()
        .find(|f| f.path.as_ref() == "docs/my notes.txt")
        .expect("notes file");
    assert_eq!(notes.status, GitChangeStatus::Added);
    assert_eq!(notes.additions, 2);
    assert_eq!(notes.deletions, 0);

    let leading = snap
        .files
        .iter()
        .find(|f| f.path.as_ref() == " leading-space.txt")
        .expect("leading-space file");
    assert_eq!(leading.status, GitChangeStatus::Added);
    assert_eq!(leading.additions, 1);

    let empty = snap
        .files
        .iter()
        .find(|f| f.path.as_ref() == "empty.txt")
        .expect("empty file");
    assert_eq!(empty.status, GitChangeStatus::Added);
    assert_eq!(empty.additions, 0);

    let bin = snap
        .files
        .iter()
        .find(|f| f.path.as_ref() == "blob.bin")
        .expect("binary file");
    assert_eq!(bin.status, GitChangeStatus::Added);
    assert_eq!(bin.additions, 0);

    let single = load_file_diff(&repo, "docs/my notes.txt", false);
    let single_file = single.file.expect("single file");
    assert_eq!(single_file.path.as_ref(), "docs/my notes.txt");
    assert_eq!(single_file.additions, 2);
    assert_eq!(single.excerpts.len(), 1);

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn turn_diff_batches_multiple_untracked_files_for_summary_revert_and_checkpoint() {
    use aera_agent_chat::TurnDiffBackend as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-turn-diff-batch-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("mkdir");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    std::fs::write(repo.join("base.txt"), "base\n").expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    // Pre-turn untracked files: one untouched, one modified during turn, one deleted during turn.
    std::fs::write(repo.join("untouched.txt"), "same\n").expect("write");
    std::fs::write(repo.join("mod_u1.txt"), "v1\n").expect("write");
    std::fs::write(repo.join("mod_u2.txt"), "a1\n").expect("write");
    std::fs::write(repo.join("del_u.txt"), "gone\n").expect("write");

    let backend = GitTurnDiffBackend;
    let snapshot = backend.capture_snapshot(&repo).expect("snapshot");
    let cp = backend.snapshot_to_checkpoint(&snapshot).expect("cp");

    std::fs::write(repo.join("mod_u1.txt"), "v1\nv2\n").expect("modify 1");
    std::fs::write(repo.join("mod_u2.txt"), "a1\na2\n").expect("modify 2");
    std::fs::remove_file(repo.join("del_u.txt")).expect("delete");
    std::fs::write(repo.join("new_u.txt"), "brand new\n").expect("create");

    let mut summary = backend.compute_summary(&repo, &snapshot).expect("summary");
    let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
    assert!(!paths.contains(&"untouched.txt"));
    assert!(paths.contains(&"mod_u1.txt"));
    assert!(paths.contains(&"mod_u2.txt"));
    assert!(paths.contains(&"del_u.txt"));
    assert!(paths.contains(&"new_u.txt"));

    assert!(backend.revert_turn(Some(&repo), &mut summary));
    assert_eq!(
        std::fs::read_to_string(repo.join("mod_u1.txt")).expect("r"),
        "v1\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("mod_u2.txt")).expect("r"),
        "a1\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("del_u.txt")).expect("r"),
        "gone\n"
    );
    assert!(!repo.join("new_u.txt").exists());

    assert!(backend.restore_turn(Some(&repo), &mut summary));
    assert!(!repo.join("del_u.txt").exists());
    assert!(repo.join("new_u.txt").exists());

    assert!(backend.restore_checkpoint(&repo, &cp));
    assert_eq!(
        std::fs::read_to_string(repo.join("mod_u1.txt")).expect("r"),
        "v1\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("del_u.txt")).expect("r"),
        "gone\n"
    );
    assert!(!repo.join("new_u.txt").exists());

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn turn_diff_batch_check_rejects_invalid_shas_and_reads_large_blobs_across_chunks() {
    use super::turn_diff::{batch_cat_file_blobs, batch_check_objects_exist};

    let repo = std::env::temp_dir().join(format!(
        "aera-turn-diff-chunks-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("mkdir");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run(&["init"]);

    // Create 120 blobs (~5 KiB of stdin > 4 KiB chunk budget), with several > 64 KiB payloads.
    let mut names = String::new();
    let mut expected_sizes = Vec::with_capacity(120);
    for i in 0..120usize {
        let name = format!("f_{i}.txt");
        let body = if i < 4 {
            format!("blob-{i}-{}", "x".repeat(80_000))
        } else {
            format!("small-{i}\n")
        };
        expected_sizes.push(body.len());
        std::fs::write(repo.join(&name), &body).expect("write");
        names.push_str(&name);
        names.push('\n');
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["hash-object", "-w", "--stdin-paths"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn git hash-object");
    {
        use std::io::Write as _;
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(names.as_bytes()).expect("write paths");
    }
    let out = child.wait_with_output().expect("wait git hash-object");
    assert!(out.status.success(), "git hash-object --stdin-paths failed");
    let shas: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    assert_eq!(shas.len(), 120);

    assert!(batch_check_objects_exist(
        &repo,
        shas.iter().map(String::as_str)
    ));
    assert!(!batch_check_objects_exist(&repo, ["", shas[0].as_str()]));
    assert!(!batch_check_objects_exist(
        &repo,
        [shas[0].as_str(), "bad sha"]
    ));
    assert!(!batch_check_objects_exist(
        &repo,
        [shas[0].as_str(), "0000000000000000000000000000000000000000"]
    ));

    let blobs = batch_cat_file_blobs(&repo, shas.iter().map(String::as_str));
    assert_eq!(blobs.len(), shas.len());
    for (sha, expected_len) in shas.iter().zip(expected_sizes) {
        let bytes = blobs.get(sha).expect("blob present");
        assert_eq!(bytes.len(), expected_len);
    }

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn turn_diff_returns_none_when_preexisting_dirty_file_is_untouched_during_turn() {
    use aera_agent_chat::TurnDiffBackend as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-turn-diff-untouched-dirty-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("src")).expect("mkdir");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    std::fs::write(
        repo.join("src/remote_acp.rs"),
        "use crate::old_url;\nlet url = None;\n",
    )
    .expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "init"]);

    // Pre-existing +2 -2 dirty change in working tree before the turn begins.
    std::fs::write(
        repo.join("src/remote_acp.rs"),
        "use crate::default_release_base_url;\nlet url = Some(default_release_base_url());\n",
    )
    .expect("dirty write");

    let backend = GitTurnDiffBackend;
    let snapshot = backend.capture_snapshot(&repo).expect("pre-turn snapshot");
    assert!(
        backend.compute_summary(&repo, &snapshot).is_none(),
        "pre-existing dirty file untouched during turn must produce None"
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn parse_raw_and_numstat_z_parses_combined_git_diff_output() {
    use super::turn_diff::parse_raw_and_numstat_z;

    let empty = parse_raw_and_numstat_z(b"");
    assert!(empty.0.is_empty() && empty.1.is_empty());

    let payload = b":100644 100644 1111111 2222222 M\x00src/lib.rs\x00:000000 100644 0000000 3333333 A\x00src/new.rs\x00:100644 000000 4444444 0000000 D\x00src/old.rs\x00:100644 100644 5555555 6666666 M\x00asset.bin\x003\t2\tsrc/lib.rs\x0010\t0\tsrc/new.rs\x000\t5\tsrc/old.rs\x00-\t-\tasset.bin\x00";
    let (entries, numstat) = parse_raw_and_numstat_z(payload);
    assert_eq!(
        entries,
        vec![
            ('M', "src/lib.rs".to_string()),
            ('A', "src/new.rs".to_string()),
            ('D', "src/old.rs".to_string()),
            ('M', "asset.bin".to_string()),
        ]
    );
    assert_eq!(numstat.get("src/lib.rs"), Some(&(3, 2)));
    assert_eq!(numstat.get("src/new.rs"), Some(&(10, 0)));
    assert_eq!(numstat.get("src/old.rs"), Some(&(0, 5)));
    assert_eq!(numstat.get("asset.bin"), Some(&(0, 0)));
}

#[test]
fn turn_summary_splits_distant_edits_in_pre_existing_untracked_file_into_separate_hunks() {
    use aera_agent_chat::TurnDiffBackend as _;
    use aera_multibuffer::DisplayMap;
    use std::fmt::Write as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-turn-diff-untracked-hunks-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("mkdir");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    std::fs::write(repo.join("tracked.txt"), "base\n").expect("write");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    let mut before = String::new();
    let mut after = String::new();
    for i in 1..=80 {
        let _ = writeln!(before, "line {i}");
        if i == 10 {
            after.push_str("line 10 changed\n");
        } else if i == 70 {
            after.push_str("line 70 changed\n");
        } else {
            let _ = writeln!(after, "line {i}");
        }
    }
    std::fs::write(repo.join("untracked_panel.rs"), &before).expect("write pre-turn untracked");

    let backend = GitTurnDiffBackend;
    let snapshot = backend.capture_snapshot(&repo).expect("snapshot");

    // Edit the pre-existing untracked file at two distant lines during the turn.
    std::fs::write(repo.join("untracked_panel.rs"), &after).expect("write edited untracked");

    let mut summary = backend.compute_summary(&repo, &snapshot).expect("summary");
    let raw_diff = summary.raw_diff.as_deref().expect("raw_diff");
    let hunk_header_count = raw_diff.lines().filter(|l| l.starts_with("@@ ")).count();
    assert_eq!(
        hunk_header_count, 2,
        "pre-existing untracked file with distant edits must emit 2 separate @@ hunks, got:\n{raw_diff}"
    );
    assert!(
        !raw_diff.contains("line 40"),
        "unchanged lines between distant hunks must be omitted from the patch"
    );

    let (mb, files) = parse_diff_bytes(raw_diff.as_bytes(), &HashSet::new(), false);
    assert_eq!(files.len(), 1);
    assert_eq!(mb.excerpts.len(), 2);
    let dm = DisplayMap::new(mb);
    assert_eq!(dm.excerpt_locations.len(), 2);
    assert!(
        dm.excerpt_locations[0].has_bottom_gap && dm.excerpt_locations[0].bottom_hidden > 40,
        "display map must collapse unchanged lines between hunks into a gap"
    );

    // Verify revert + raw_diff fallback restore round-trips cleanly via git apply.
    assert!(backend.revert_turn(Some(&repo), &mut summary));
    assert_eq!(
        std::fs::read_to_string(repo.join("untracked_panel.rs")).expect("read reverted"),
        before
    );
    let mut state = GitTurnState::from_summary(&summary);
    state.post_turn_commit_hash = Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
    state.save_into(&mut summary);
    assert!(backend.restore_turn(Some(&repo), &mut summary));
    assert_eq!(
        std::fs::read_to_string(repo.join("untracked_panel.rs")).expect("read restored"),
        after
    );

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn turn_diff_and_checkpoint_preserve_lf_when_core_autocrlf_is_true() {
    use aera_agent_chat::TurnDiffBackend as _;

    let repo = std::env::temp_dir().join(format!(
        "aera-autocrlf-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).expect("mkdir repo");
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?} failed");
    };
    run(&["init"]);
    run(&["config", "core.autocrlf", "true"]);
    std::fs::write(repo.join("lf.txt"), "line1\nline2\n").expect("write lf");
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);

    let backend = GitTurnDiffBackend;
    let cp = backend.capture_snapshot(&repo).expect("capture checkpoint");
    let cp_json = backend
        .snapshot_to_checkpoint(&cp)
        .expect("serialize checkpoint");
    std::fs::write(repo.join("lf.txt"), "line1\nchanged\n").expect("edit lf");

    let mut summary = backend.compute_summary(&repo, &cp).expect("summary");
    assert!(backend.revert_turn(Some(&repo), &mut summary));
    assert_eq!(
        std::fs::read(repo.join("lf.txt")).expect("read bytes"),
        b"line1\nline2\n",
        "revert must preserve exact LF bytes even with core.autocrlf=true"
    );

    std::fs::write(repo.join("lf.txt"), "line1\nchanged-again\n").expect("edit again");
    assert!(backend.restore_checkpoint(&repo, &cp_json));
    assert_eq!(
        std::fs::read(repo.join("lf.txt")).expect("read checkpoint bytes"),
        b"line1\nline2\n",
        "checkpoint restore must preserve exact LF bytes even with core.autocrlf=true"
    );

    let _ = std::fs::remove_dir_all(&repo);
}
