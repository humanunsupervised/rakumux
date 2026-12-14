use super::*;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{symlink, PermissionsExt};

const ORIGIN: &str = "https://example.test/sample.git";

fn target() -> MachineView {
    MachineView {
        id: session_core::ids::MachineId::from_string("sprite-one"),
        name: "sprite-one".into(),
        url: "https://sprite-one.example.test".into(),
        state: Default::default(),
        version: None,
        error: None,
        added_at: 0,
    }
}

#[test]
fn consent_covers_only_named_keys_in_the_reviewed_checkout_and_destination() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let folder = root.path();
    fs::create_dir(folder.join("api")).unwrap();
    fs::write(
        folder.join("api/config.env"),
        "export OK=demo-secret\nTOKEN=excluded\n",
    )
    .unwrap();
    fs::write(folder.join(".env.production"), "LIVE=1").unwrap();
    fs::write(folder.join(".env.example"), "KEY=placeholder").unwrap();
    symlink("api/config.env", folder.join(".env.link")).unwrap();
    let mut first = Project::scan(home.path(), folder, ORIGIN, &target(), "Test");
    assert_eq!(first.files.len(), 1);
    assert_eq!(first.selected(), 0);
    let key = &mut first.files[0].keys[0];
    assert_eq!(key.name, "OK");
    key.selected = true;
    first.remember().unwrap();
    assert_eq!(
        fs::metadata(&first.preferences)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let stored = fs::read_to_string(&first.preferences).unwrap();
    assert_eq!(stored, r#"{"api/config.env":["OK"]}"#);
    fs::write(
        folder.join("api/config.env"),
        "EXTRA=extra\nOK=new-value\nTOKEN=still-excluded\n",
    )
    .unwrap();
    fs::write(folder.join(".env"), "OK=in-another-file\n").unwrap();
    let next = Project::scan(home.path(), folder, ORIGIN, &target(), "Test");
    assert_eq!(next.selected(), 1);
    let bytes = next.archive().unwrap();
    let mut archive = tar::Archive::new(bytes.as_slice());
    let mut entries = archive.entries().unwrap();
    let mut entry = entries.next().unwrap().unwrap();
    assert_eq!(entry.path().unwrap().to_str(), Some("api/config.env"));
    assert_eq!(entry.header().mode().unwrap(), 0o600);
    let mut text = String::new();
    entry.read_to_string(&mut text).unwrap();
    assert_eq!(text, "OK=new-value\n");
    assert!(entries.next().is_none());
    let other = MachineView {
        url: "https://different.example.test".into(),
        ..target()
    };
    assert_eq!(
        Project::scan(home.path(), folder, ORIGIN, &other, "Test").selected(),
        0
    );
    assert_eq!(
        Project::scan(home.path(), folder, "new-origin", &target(), "Test").selected(),
        0
    );
    assert_eq!(
        Project::scan(home.path(), folder, ORIGIN, &target(), "Other").selected(),
        0
    );
    assert!(check_target(home.path(), &other, false).is_err());
}

#[test]
fn urls_show_only_the_endpoint_and_edits_never_enter_preferences() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join(".env"),
        "DATABASE_URL='postgresql://alice:private@127.0.0.1:5433/test_db?token=secret#key'\n",
    )
    .unwrap();
    let mut project = Project::scan(home.path(), root.path(), ORIGIN, &target(), "Test");
    let key = &mut project.files[0].keys[0];
    assert_eq!(
        key.endpoint().as_deref(),
        Some("postgresql://127.0.0.1:5433/test_db")
    );
    assert!(key.loopback());
    for invalid in [
        "postgres://db/a\nTOKEN=bad",
        "https://host/db",
        "postgres://x/${SECRET}",
    ] {
        assert!(key.replace_url(invalid).is_err());
    }
    assert!(!key.selected);
    key.replace_url("postgres://user:private@db:5432/demo?sslmode=require")
        .unwrap();
    assert_eq!(key.endpoint().as_deref(), Some("postgres://db:5432/demo"));
    assert!(!key.loopback());
    assert!(key.selected);
    assert!(project.compose_command().is_none());
    project.remember().unwrap();
    let again = Project::scan(home.path(), root.path(), ORIGIN, &target(), "Test");
    assert_eq!(again.selected(), 0);
    assert!(again.files[0].keys[0].loopback());
}

#[test]
fn compose_is_data_and_only_chosen_services_become_shell_words() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("compose.yml"),
        r#"
services:
  db:
    image: docker.io/library/postgres:17
    ports:
      - "127.0.0.1:5433:5432"
      - {target: 5432, published: "5434"}
  cache:
    image: redis:7
  "attack; unwanted":
    image: invalid
"#,
    )
    .unwrap();
    let mut warnings = Vec::new();
    let mut compose = Compose::discover(dir.path(), &mut warnings).unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(compose.command().is_none());
    assert_eq!(compose.services.len(), 2);
    let db = &mut compose.services[1];
    assert_eq!(db.image, "docker.io/library/postgres:17");
    assert_eq!(db.ports, ["5433 → 5432", "5434 → 5432"]);
    db.selected = true;
    assert_eq!(
        compose.command().as_deref(),
        Some("docker compose -f compose.yml up -d --no-deps db")
    );
}

#[test]
fn ambiguous_dotenv_syntax_is_never_split_into_selectable_keys() {
    for invalid in [
        "MULTI=\"secret\nTOKEN=private\n\"",
        "TOKEN=one\nTOKEN=two",
        "not an assignment",
        "A=bad\0",
    ] {
        assert!(assignments(invalid).is_none());
    }
    let keys =
        assignments("# note\r\nexport A = 'one two' # private\r\n B=visible # note\r\n").unwrap();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[1].value, "visible");
    assert_eq!(keys[0].value, "'one two'");
}
