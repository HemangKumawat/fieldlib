use std::process::Command;

#[test]
fn root_default_env_and_cli_precedence_work_without_lab_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let binary = env!("CARGO_BIN_EXE_fieldlib");
    let run = |args: &[&str], env_root: Option<&str>| {
        let mut cmd = Command::new(binary);
        cmd.current_dir(tmp.path())
            .env_remove("FIELDLIB_ROOT")
            .args(args);
        if let Some(root) = env_root {
            cmd.env("FIELDLIB_ROOT", root);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap();
    };
    run(&["stats"], None);
    assert!(tmp.path().join(".fieldlib/library.db").is_file());
    run(&["stats"], Some("env-library"));
    assert!(tmp.path().join("env-library/library.db").is_file());
    run(&["--root", "cli-library", "stats"], Some("ignored-library"));
    assert!(tmp.path().join("cli-library/library.db").is_file());
    assert!(!tmp.path().join("ignored-library").exists());
}
