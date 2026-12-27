use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;
#[tokio::test]
async fn p210_diff_format_and_comparison_modes_use_builtin_entrypoint() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    for (name, data) in [
        ("lf", &b"one\ntwo\n"[..]),
        ("crlf", b"one\r\ntwo\r\n"),
        ("space", b"o ne \n t w\to"),
        ("other", b"one\nthree\n"),
        ("binary", b"one \0\n"),
        ("binary2", b"one\0\n"),
    ] {
        std::fs::write(root.path().join(name), data).unwrap();
    }
    for d in ["a", "b"] {
        std::fs::create_dir(root.path().join(d)).unwrap();
    }
    std::fs::write(root.path().join("a/sub.tmp"), b"old").unwrap();
    std::fs::write(root.path().join("b/sub.tmp"), b"new").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    for (script,status,stdout) in [
        ("diff --strip-trailing-cr -q lf crlf",0,""),
        ("diff -w lf space",0,""),
        ("diff -qw binary binary2",1,"Files binary and binary2 differ\n"),
        ("diff -U0 --label=OLD --label=NEW lf other",1,"--- OLD\n+++ NEW\n@@ -2 +2 @@\n-two\n+three\n"),
        ("diff -C1 --label=OLD --label=NEW lf other",1,"*** OLD\n--- NEW\n***************\n*** 1,2 ****\n  one\n! two\n--- 1,2 ----\n  one\n! three\n"),
        ("diff --unchanged-group-format='%=' --old-group-format='' --new-group-format='' --changed-group-format='' lf other",1,"one\n"),
        ("diff --unchanged-group-format='%=' lf lf",0,"one\ntwo\n"),
        ("diff --unchanged-group-format='D%<|%>|%=Z' --changed-group-format='C%<|%>|%=Z' lf other",1,"Done\n|one\n|one\nZCtwo\n|three\n|two\nZ"),
        ("diff -rq --exclude='' a b",1,"Files a/sub.tmp and b/sub.tmp differ\n"),
        ("diff -rq --exclude='' --exclude='sub.?mp' a b",0,""),
        ("diff -rq --exclude='' --exclude='different' a b",1,"Files a/sub.tmp and b/sub.tmp differ\n"),
        ("diff -rq --exclude='' --exclude='*' a b",0,""),
        ("diff -rq --exclude='*.tmp' a b",0,""),
    ] {
        let r=host.runtime().execute(ExecutionRequest{script:script.into(),cwd:root.path().into(),state_root:state.path().into(),environment:BTreeMap::new(),limits:ExecutionLimits::default(),correlation:BTreeMap::new()}).await.unwrap();
        assert_eq!(r.outcome,ExecutionOutcome::Completed,"{script}: {:?}",r.runtime_error);
        assert_eq!(r.shell_exit_code,Some(status),"{script}");assert_eq!(r.stdout.retained,stdout.as_bytes(),"{script}");assert!(r.stderr.retained.is_empty(),"{script}");
        assert!(!r.evidence.iter().any(|e|e.kind=="capability_resolution"),"{script}");
    }
}

#[tokio::test]
async fn wide_diff_formats_forward_reverse_and_normalized_once() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let common = "same\n".repeat(20_001);
    std::fs::write(root.path().join("a"), format!("{common}old\n")).unwrap();
    std::fs::write(root.path().join("b"), format!("{common}new\n")).unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    for (script, expected) in [
        ("diff a b", "20002c20002\n< old\n---\n> new\n"),
        ("diff b a", "20002c20002\n< new\n---\n> old\n"),
        (
            "diff -U0 --label=L --label=R a b",
            "--- L\n+++ R\n@@ -20002 +20002 @@\n-old\n+new\n",
        ),
        (
            "diff -w --strip-trailing-cr a b",
            "20002c20002\n< old\n---\n> new\n",
        ),
    ] {
        let r = host
            .runtime()
            .execute(ExecutionRequest {
                script: script.into(),
                cwd: root.path().into(),
                state_root: state.path().into(),
                environment: BTreeMap::new(),
                limits: ExecutionLimits::default(),
                correlation: BTreeMap::new(),
            })
            .await
            .unwrap();
        assert_eq!(
            r.outcome,
            ExecutionOutcome::Completed,
            "{script}: {:?}",
            r.runtime_error
        );
        assert_eq!(r.shell_exit_code, Some(1));
        assert_eq!(r.stdout.retained, expected.as_bytes(), "{script}");
        assert!(r.stderr.retained.is_empty());
    }
}
