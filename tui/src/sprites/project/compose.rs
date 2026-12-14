//! Read a project's Compose declarations as data, without interpolation.
//! A selected command is only ever typed into the new shell for review.

use serde::Deserialize;
use serde_yaml_ng::Value;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone)]
pub(crate) struct Compose {
    pub path: &'static str,
    pub services: Vec<Service>,
}

#[derive(Clone)]
pub(crate) struct Service {
    pub name: String,
    pub image: String,
    pub ports: Vec<String>,
    pub selected: bool,
}

#[derive(Deserialize)]
struct Manifest {
    services: BTreeMap<String, Definition>,
}

#[derive(Deserialize)]
struct Definition {
    image: Option<String>,
    #[serde(default)]
    ports: Vec<Value>,
}

fn port(value: &Value) -> Option<String> {
    let number = |v: &Value| -> Option<u16> {
        v.as_u64()
            .and_then(|p| p.try_into().ok())
            .or_else(|| v.as_str()?.parse().ok())
    };
    if let Some(target) = value.get("target").and_then(number) {
        return Some(format!(
            "{} → {target}",
            value.get("published").and_then(number)?
        ));
    }
    let mut parts = value.as_str()?.split('/').next()?.rsplit(':');
    let target: u16 = parts.next()?.parse().ok()?;
    let published: u16 = parts.next()?.parse().ok()?;
    Some(format!("{published} → {target}"))
}

impl Compose {
    pub(super) fn discover(folder: &Path, warnings: &mut Vec<String>) -> Option<Self> {
        let path = [
            "compose.yaml",
            "compose.yml",
            "docker-compose.yaml",
            "docker-compose.yml",
        ]
        .into_iter()
        .find(|name| folder.join(name).is_file())?;
        let Some(definition) = super::read_file(&folder.join(path))
            .and_then(|yaml| serde_yaml_ng::from_str::<Manifest>(&yaml).ok())
        else {
            warnings.push(format!("Cannot inspect {path}"));
            return None;
        };
        let mut services = Vec::new();
        for (name, def) in definition.services {
            if !name
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
            {
                warnings.push(format!("Invalid service name in {path}"));
                continue;
            }
            let image = match def.image {
                Some(s)
                    if !s.is_empty()
                        && s.len() <= 255
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"./:_-".contains(&b)) =>
                {
                    s
                }
                Some(_) => "Check image in Compose".to_string(),
                None => "Local build".to_string(),
            };
            services.push(Service {
                name,
                image,
                ports: def.ports.iter().filter_map(port).collect(),
                selected: false,
            });
        }
        (!services.is_empty()).then_some(Self { path, services })
    }

    pub(super) fn command(&self) -> Option<String> {
        let services: Vec<_> = self
            .services
            .iter()
            .filter(|s| s.selected)
            .map(|s| s.name.as_str())
            .collect();
        (!services.is_empty()).then(|| {
            format!(
                "docker compose -f {} up -d --no-deps {}",
                self.path,
                services.join(" ")
            )
        })
    }

    pub(crate) fn clear(&mut self) {
        for service in &mut self.services {
            service.selected = false;
        }
    }
}
