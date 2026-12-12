use flint_runtime::filesystem::FileSystem;
use std::path::Path;

#[test]
fn write_rejects_missing_parent_without_creating_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let filesystem = FileSystem::new(&root).unwrap();

    let result = filesystem.write(
        &root,
        Path::new("missing/output.txt"),
        b"must not create parent",
        false,
    );

    assert!(result.is_err());
    assert!(!root.join("missing").exists());
}

#[cfg(unix)]
#[test]
fn append_rejects_a_dangling_symlink_without_writing_outside_the_workspace() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    let outside = temp.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let outside_target = outside.join("new.txt");
    symlink(&outside_target, root.join("redirect.txt")).unwrap();
    let filesystem = FileSystem::new(&root).unwrap();

    assert!(filesystem
        .write(&root, Path::new("redirect.txt"), b"escaped", true)
        .is_err());
    assert!(!outside_target.exists());
}

#[test]
fn write_publishes_exact_bytes_without_leaving_a_stage_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let filesystem = FileSystem::new(&root).unwrap();
    let target = root.join("output.txt");
    std::fs::write(&target, b"old").unwrap();

    filesystem
        .write(&root, Path::new("output.txt"), b"complete replacement", false)
        .unwrap();

    assert_eq!(std::fs::read(&target).unwrap(), b"complete replacement");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
}

#[test]
fn concurrent_appends_preserve_every_payload() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let filesystem = FileSystem::new(&root).unwrap();
    let target = root.join("output.txt");
    std::fs::write(&target, b"").unwrap();
    let workers = 24usize;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(workers));

    let threads = (0..workers)
        .map(|index| {
            let filesystem = filesystem.clone();
            let root = root.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                filesystem
                    .write(
                        &root,
                        Path::new("output.txt"),
                        &[b'a' + index as u8],
                        true,
                    )
                    .unwrap();
            })
        })
        .collect::<Vec<_>>();
    for thread in threads {
        thread.join().unwrap();
    }

    let mut actual = std::fs::read(&target).unwrap();
    actual.sort_unstable();
    let mut expected = (0..workers).map(|index| b'a' + index as u8).collect::<Vec<_>>();
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

#[test]
fn append_keeps_the_existing_file_object() {
    let workspace = tempfile::tempdir().unwrap();
    let target = workspace.path().join("output.txt");
    let alias = workspace.path().join("same-file.txt");
    std::fs::write(&target, b"old").unwrap();
    std::fs::hard_link(&target, &alias).unwrap();
    let filesystem = FileSystem::new(workspace.path()).unwrap();

    filesystem.write(workspace.path(), Path::new("output.txt"), b"-new", true).unwrap();

    assert_eq!(std::fs::read(&target).unwrap(), b"old-new");
    assert_eq!(std::fs::read(&alias).unwrap(), b"old-new");
}

#[cfg(windows)]
#[tokio::test]
async fn production_policy_matches_case_variant_windows_root_identity() {
    use flint_runtime::{
        AuthorizationRequest, HostPolicyConfig, PolicyDecision, PolicyEngine, PolicyProfile,
    };

    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let configs = tempfile::tempdir().unwrap();
    let allowed = workspace.path().join("Étage");
    let policy_path = configs.path().join("policy.toml");
    let policy = format!(
        "schema_version = 1\n[filesystem]\nmode = 'roots'\nread_roots = ['{}']\n[network]\nmode = 'deny'\n[process]\nmode = 'granted-only'\n",
        allowed.display()
    );
    std::fs::write(&policy_path, policy).unwrap();
    let config = HostPolicyConfig::load(
        PolicyProfile::Operator,
        Some(&policy_path),
        workspace.path(),
        state.path(),
    )
    .unwrap();
    let case_variant = workspace.path().join("étage").join("missing.txt");

    assert!(matches!(
        config
            .evaluate(AuthorizationRequest::FileRead {
                execution_id: "test".into(),
                path: case_variant,
            })
            .await
            .unwrap(),
        PolicyDecision::Allow
    ));
}
