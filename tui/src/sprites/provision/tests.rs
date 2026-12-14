use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn executable(file: &Path, text: &str) {
    std::fs::write(file, format!("#!/bin/bash\n{text}\n")).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn inventory_and_install_run_outside_the_project_then_check_again() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    let bin = home.path().join(".local/bin");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    executable(&project.join("npm"), r#"touch "$HOME/ran-project""#);
    executable(&project.join("node"), r#"touch "$HOME/ran-project""#);
    executable(&bin.join("node"), "echo v24.1.2");
    executable(
        &bin.join("npm"),
        r#"[[ "$*" == 'install --global --no-fund --no-audit @openai/codex' ]] || exit 5
echo installed >> "$HOME/changes"
echo '#!/bin/bash' > "$HOME/.local/bin/codex"
chmod +x "$HOME/.local/bin/codex""#,
    );
    let run = |script: &str| {
        let out = std::process::Command::new("/bin/bash")
            .args(["--norc", "-c", script])
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", format!("{}:{}", project.display(), bin.display()))
            .current_dir(&project)
            .output()
            .unwrap();
        Ok((
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        ))
    };
    let profile = Profile {
        agents: vec!["codex".into()],
        runtimes: [("node".into(), "24".into())].into(),
        ..Default::default()
    };
    let mut tools = inventory::scan(run).unwrap();
    // A system-wide codex on the test runner isn't part of our fixture.
    tools.retain(|tool| tool.name != "codex");
    let plan = build_plan("demo", &profile, &tools);
    assert_eq!(plan.actions.len(), 1);
    assert!(plan.notes.is_empty(), "{:?}", plan.notes);
    assert!(!home.path().join("changes").exists());
    execute(&plan, run).unwrap();
    let retry = build_plan("demo", &profile, &inventory::scan(run).unwrap());
    assert!(retry.actions.is_empty());
    execute(&retry, run).unwrap();
    assert_eq!(
        std::fs::read_to_string(home.path().join("changes")).unwrap(),
        "installed\n"
    );
    assert!(!home.path().join("ran-project").exists());
}

#[test]
fn profiles_contribute_no_shell_or_package_arguments() {
    for name in ["", "--flag", "a b", "run;exit", "$(date)", "a\nb", "../x"] {
        let profile = Profile {
            tools: vec![name.into()],
            ..Default::default()
        };
        assert!(validate(&profile).is_err());
    }
    let profile = Profile {
        tools: vec!["psql".into(), "custom".into()],
        agents: vec!["codex".into()],
        runtimes: [("python".into(), "3.1".into())].into(),
        ..Default::default()
    };
    validate(&profile).unwrap();
    let tools =
        inventory::scan(|_| Ok((0, "rkmx\tpython3\tPython 3.13.1\nrkmx-complete\n".into())))
            .unwrap();
    let plan = build_plan("example", &profile, &tools);
    assert_eq!(plan.actions.len(), 1);
    assert!(plan.actions[0].ends_with(" postgresql-client"));
    assert!(plan.notes.iter().any(|s| s.contains("custom")));
    assert!(plan.notes.iter().any(|s| s.contains("3.13.1")));
    assert!(plan.notes.iter().any(|s| s.contains("Install npm")));
    assert!(execute(&plan, |_| Ok((1, "PRIVATE".into()))).is_err_and(|s| !s.contains("PRIVATE")));
    assert!(
        execute(&plan, |_| Ok((0, "rkmx-complete\n".into()))).is_err_and(|s| s.contains("psql"))
    );
}

#[test]
fn incomplete_or_failed_inventory_never_proposes_installing_everything() {
    assert!(inventory::scan(|_| Ok((0, "rkmx\tpython3\tPython".into()))).is_err());
    assert!(inventory::scan(|_| Ok((2, "rkmx-complete\n".into()))).is_err());
    let home = tempfile::tempdir().unwrap();
    assert!(inventory(home.path(), true).is_err());
}

#[test]
fn only_approved_packages_are_installed_in_dependency_order() {
    use crate::profiles::Compute;
    let mut profile = Profile {
        tools: vec!["npm".into(), "docker".into(), "pip".into()],
        agents: vec!["opencode".into()],
        runtimes: [
            ("node".into(), "present".into()),
            ("go".into(), "1.24".into()),
        ]
        .into(),
        compute: Some(Compute {
            cpus: 4,
            memory_gib: 8,
        }),
        ..Default::default()
    };
    validate(&profile).unwrap();
    let plan = build_plan("demo", &profile, &[]);
    assert_eq!(plan.actions.len(), 2);
    assert!(plan.actions[0].ends_with(" nodejs npm python3-pip"));
    assert!(plan.actions[1].ends_with(" @opencode/cli"));
    assert!(plan.notes.iter().any(|s| s.contains("docker")));
    assert!(plan.notes.iter().any(|s| s.contains("go 1.24")));
    assert!(plan.notes.iter().any(|s| s.contains("4 CPUs")));
    let mut ran = Vec::new();
    execute(&plan, |script| {
        ran.push(script.to_owned());
        Ok((
            0,
            "rkmx\tnode\tv24.1.0\nrkmx\tnpm\t\nrkmx\tpip3\t\nrkmx\topencode\t\nrkmx-complete\n"
                .into(),
        ))
    })
    .unwrap();
    assert_eq!(ran.len(), 3);
    assert!(ran[0].contains(&plan.actions[0]));
    assert!(ran[1].contains(&plan.actions[1]));
    profile.tools.push("npm".into());
    assert!(validate(&profile).is_err());
    profile.tools.pop();
    profile
        .runtimes
        .insert("node".into(), "latest || true".into());
    assert!(validate(&profile).is_err());
}

#[test]
fn a_failed_runtime_probe_never_confirms_a_working_install() {
    let profile = Profile {
        runtimes: [("node".into(), "present".into())].into(),
        ..Default::default()
    };
    let failed = |_: &str| Ok((0, "rkmx\tnode\t\nrkmx-complete\n".to_owned()));
    let plan = build_plan("demo", &profile, &[]);
    assert!(execute(&plan, failed).is_err_and(|s| s.contains("node")));
    let recheck = build_plan("demo", &profile, &inventory::scan(failed).unwrap());
    assert!(recheck.actions.is_empty());
    assert!(recheck.notes.iter().any(|s| s.contains("node")));
}
