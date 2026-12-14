//! A task has a private connection record and an immutable provider identity.
//! Only an explicit creation here can put a Sprite on the removal list.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    id: String,
    url: String,
}

pub fn fresh(home: &Path) -> PathBuf {
    home.join("task-sprites").join(format!(
        "raku-{}",
        MachineId::generate().to_string().to_ascii_lowercase()
    ))
}

fn name_of(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let id = name.strip_prefix("raku-")?;
    (id.len() == 26
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    .then_some(name)
}

pub fn read(path: &Path) -> Option<Task> {
    let task: Task = serde_json::from_slice(&std::fs::read(path.join("task.json")).ok()?).ok()?;
    (task.name == name_of(path)? && !task.id.is_empty() && task.url.starts_with("https://"))
        .then_some(task)
}

pub fn list(home: &Path) -> Vec<Task> {
    let mut tasks: Vec<_> = std::fs::read_dir(home.join("task-sprites"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| read(&entry.path()))
        .collect();
    tasks.sort_by(|a, b| b.name.cmp(&a.name));
    tasks
}

impl Task {
    pub fn path(&self, home: &Path) -> PathBuf {
        home.join("task-sprites").join(&self.name)
    }

    fn matches(&self, sprite: &Sprite) -> bool {
        sprite.id.as_deref() == Some(&self.id) && sprite.url == self.url
    }

    pub fn verify(&self, client: &Sprites) -> Result<Sprite, String> {
        client
            .sprite(&self.name)?
            .filter(|s| self.matches(s))
            .ok_or_else(|| "Task Sprite missing or replaced. Check your Fly organization.".into())
    }
}

pub fn connect(
    api: &dyn SessionApi,
    path: &Path,
    token: &str,
    feed: Option<Feed<'_>>,
    progress: &mut dyn FnMut(Step),
) -> Result<Connected, String> {
    let client = Sprites::new(token)?;
    let name = name_of(path).ok_or("Invalid task Sprite name")?;
    progress(Step::Create);
    let (saved, sprite) = prepare_task(&client, path, name)?;
    let ready = install(&client, name, sprite, progress)?;
    register(api, path, saved, &client, ready, feed, progress)
}

fn prepare_task(client: &Sprites, path: &Path, name: &str) -> Result<(Saved, Sprite), String> {
    let mut saved = load(path);
    let sprite = if path.exists() {
        read(path)
            .ok_or("Missing task Sprite record")?
            .verify(client)?
    } else {
        let sprite = client.create(name)?;
        let task = Task {
            name: name.into(),
            id: sprite
                .id
                .clone()
                .ok_or_else(|| format!("Fly returned no ID for {name}. Check it on Fly."))?,
            url: sprite.url.clone(),
        };
        write_private(
            &path.join("task.json"),
            &serde_json::to_vec(&task).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("Created {name} on Fly but couldn't save its ID: {e}"))?;
        sprite
    };
    saved.token = Some(client.token.clone());
    saved.sprite = Some(name.into());
    save(path, &saved)?;
    Ok((saved, sprite))
}

/// Bind the approval to the same registered machine and provider endpoint.
pub fn checked_client(path: &Path, machine: &MachineView) -> Result<(Sprites, String), String> {
    let saved = load(path);
    let name = saved.sprite.ok_or("No Sprite selected")?;
    let client = Sprites::new(&saved.token.ok_or("Missing Sprites token")?)?;
    let remote = if let Some(task) = read(path) {
        if name != task.name {
            return Err("Task Sprite name changed".into());
        }
        task.verify(&client)?
    } else {
        client.sprite(&name)?.ok_or("Sprite not found")?
    };
    if saved.machine.as_deref() != Some(machine.id.as_str())
        || remote.url != machine.url.trim_end_matches('/')
    {
        return Err("Sprite changed. Reconnect it before continuing.".into());
    }
    Ok((client, name))
}

fn ensure_idle(code: i32, output: &str) -> Result<(), String> {
    let data = serde_json::from_str::<Value>(output).ok();
    let sessions = data
        .as_ref()
        .and_then(|v| v["sessions"].as_array())
        .filter(|_| code == 0)
        .ok_or("Couldn't verify open sessions. The Sprite was kept.")?;
    for session in sessions {
        if !matches!(session["status"].as_str(), Some("exited" | "dead")) {
            return Err("Close all sessions on this task Sprite before removing it.".into());
        }
    }
    Ok(())
}

pub fn remove(
    api: &dyn SessionApi,
    home: &Path,
    task: &Task,
    account: Option<&dyn AccountAccess>,
) -> Result<String, String> {
    let path = task.path(home);
    if read(&path).as_ref() != Some(task) || load(home).sprite.as_deref() == Some(&task.name) {
        return Err("Only a separate task Sprite can be removed.".into());
    }
    let saved = load(&path);
    let client = Sprites::new(saved.token.as_deref().ok_or("Missing Sprites token")?)?;
    remove_with(&client, api, home, task, account)
}

fn remove_with(
    client: &Sprites,
    api: &dyn SessionApi,
    home: &Path,
    task: &Task,
    account: Option<&dyn AccountAccess>,
) -> Result<String, String> {
    let path = task.path(home);
    let saved = load(&path);
    task.verify(client)?;
    let (code, output) =
        client.exec(&task.name, r#""$HOME/.local/bin/rakumux" ls --all --json"#)?;
    ensure_idle(code, &output)?;
    let machine = connected(api, &path).map_err(|e| e.message)?;
    if let Some(m) = &machine {
        if m.url.trim_end_matches('/') != task.url
            || load(home).machine.as_deref() == Some(m.id.as_str())
        {
            return Err("This Sprite is also configured as a saved machine.".into());
        }
    }
    if let (Some(account), Some(id)) = (account, saved.machine.as_deref()) {
        account.revoke_machine(id)?;
    }
    task.verify(client)?;
    let res = client.send(
        client
            .http
            .delete(format!("{}/v1/sprites/{}", client.base, task.name)),
    )?;
    if res.status().as_u16() != 204 {
        return Err(format!("Fly did not confirm removal ({})", res.status()));
    }
    if let Some(m) = machine {
        api.remove_machine(&m.id).map_err(|e| {
            format!(
                "Removed on Fly. Disconnect the local machine: {}",
                e.message
            )
        })?;
    }
    std::fs::remove_dir_all(path)
        .map_err(|e| format!("Removed on Fly. Couldn't clear local settings: {e}"))?;
    Ok(task.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_created_tasks_with_a_matching_record_can_be_listed() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh(dir.path());
        let name = name_of(&path).unwrap().to_owned();
        let task = Task {
            name,
            id: "one".into(),
            url: "https://a.sprites.app".into(),
        };
        for p in [
            path,
            fresh(dir.path()),
            dir.path().join("task-sprites/my-sprite"),
        ] {
            write_private(&p.join("task.json"), &serde_json::to_vec(&task).unwrap()).unwrap();
        }
        assert_eq!(list(dir.path()), vec![task.clone()]);
        assert!(!task.matches(&Sprite {
            url: task.url.clone(),
            id: Some("two".into())
        }));
    }

    #[test]
    fn removal_requires_a_confirmed_idle_machine() {
        assert!(ensure_idle(0, r#"{"sessions":[]}"#).is_ok());
        assert!(ensure_idle(1, r#"{"sessions":[]}"#).is_err());
        assert!(ensure_idle(0, r#"{"sessions":[{"status":"live"}]}"#).is_err());
        assert!(ensure_idle(0, r#"{"sessions":[{}]}"#).is_err());
        assert!(ensure_idle(0, "").is_err());
    }
    #[test]
    fn create_retry_and_remove_contact_only_the_managed_task() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let path = fresh(home);
        let name = name_of(&path).unwrap();
        let original = Saved {
            sprite: Some("kept".into()),
            ..Default::default()
        };
        save(home, &original).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Sprites {
            base: format!("http://{}", listener.local_addr().unwrap()),
            http: reqwest::blocking::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            token: "fixture".into(),
        };
        let uri = format!("/v1/sprites/{name}");
        let provider = std::thread::spawn(move || {
            let sprite = r#"{"id":"unique","url":"https://test.sprites.app/"}"#;
            for (method, url, status, body) in [
                ("POST", "/v1/sprites", "201 Created", sprite),
                ("GET", &uri, "200 OK", sprite),
                ("GET", &uri, "200 OK", sprite),
                (
                    "POST",
                    &format!("{uri}/exec"),
                    "200 OK",
                    "\x01{\"sessions\":[{\"status\":\"live\"}]}\x03\x00",
                ),
                ("GET", &uri, "200 OK", sprite),
                (
                    "POST",
                    &format!("{uri}/exec"),
                    "200 OK",
                    "\x01{\"sessions\":[]}\x03\x00",
                ),
                ("GET", &uri, "200 OK", sprite),
                ("DELETE", &uri, "204 No Content", ""),
            ] {
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                let request: Vec<_> = line.split_whitespace().collect();
                assert_eq!(request[0], method);
                assert_eq!(request[1].split('?').next(), Some(url));
                let mut length = 0;
                loop {
                    line.clear();
                    stream.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = size.trim().parse().unwrap();
                    }
                }
                let mut data = vec![0; length];
                stream.read_exact(&mut data).unwrap();
                if status == "201 Created" {
                    let value: Value = serde_json::from_slice(&data).unwrap();
                    assert_eq!(value["name"], uri.rsplit('/').next().unwrap());
                }
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let api = crate::app::testing::FakeApi::new(vec![]);
        prepare_task(&client, &path, name).unwrap();
        let task = read(&path).unwrap();
        prepare_task(&client, &path, name).unwrap();
        assert!(remove_with(&client, api.as_ref(), home, &task, None)
            .unwrap_err()
            .contains("Close all"));
        assert!(path.exists());
        assert_eq!(
            remove_with(&client, api.as_ref(), home, &task, None).unwrap(),
            name
        );
        assert!(!path.exists());
        assert_eq!(load(home), original);
        provider.join().unwrap();
    }
}
